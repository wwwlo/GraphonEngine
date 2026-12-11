//! Cloth tearing, elastoplastic residual deformation and dynamic topology.
//!
//! The GPU path is split deliberately:
//! * ElementDeactivation mirrors the pinned tinyNeDO demo: damaged triangles and
//!   hinges are disabled in-place and rendering culls disabled faces.
//! * DynamicVertexSplit treats an edge fracture as a topology event. At the next
//!   safe synchronization point the CPU duplicates material vertices along the
//!   crack, rebuilds cloth adjacency/hinges, locally reclusters the fine
//!   multigrid level and emits new render indices.
//!
//! Topology mutation is never performed from inside a compute pass.

use crate::{
    preprocess::{ClusterGraph, Csr, PreparedMesh},
    solver::uniforms::TearParams,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const INVALID: u32 = u32::MAX;
const EVENT_HEADER_WORDS: usize = 4;
const EVENT_WORDS: usize = 8;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TearingMode {
    #[default]
    ElementDeactivation = 0,
    DynamicVertexSplit = 1,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct TearingComponent {
    pub mode: TearingMode,
    pub enable_tearing: bool,
    pub enable_plasticity: bool,
    pub yield_threshold: f32,
    /// Plastic relaxation rate in 1/second.
    pub yield_rate: f32,
    pub tear_threshold: f32,
    pub min_dm_scale: f32,
    /// Stretch ratio where progressive connection weakening starts.
    pub weakening_start: f32,
    /// Damage accumulation rate in 1/second per unit excess stretch.
    pub weakening_rate: f32,
    /// Lowest fracture stretch after accumulated weakening.
    pub min_strength: f32,
    pub event_capacity: u32,
    pub cluster_size: usize,
    pub bending_stiffness: f64,
    /// Reserved topology headroom used by dynamic GPU buffer planning.
    pub reserve_ratio: f32,
    /// Number of fine-graph rings included in the local multigrid rebuild set.
    pub local_rebuild_rings: u32,
}

impl Default for TearingComponent {
    fn default() -> Self {
        Self {
            mode: TearingMode::DynamicVertexSplit,
            enable_tearing: true,
            enable_plasticity: true,
            yield_threshold: 1.09,
            // Upstream preset used 0.22 per ~60 Hz update. GraphonEngine uses
            // an explicit per-second rate so substep count does not change it.
            yield_rate: 13.2,
            tear_threshold: 1.24,
            min_dm_scale: 1.5,
            weakening_start: 1.06,
            weakening_rate: 2.4,
            min_strength: 1.08,
            event_capacity: 16384,
            cluster_size: 16,
            bending_stiffness: 1.0e-3,
            reserve_ratio: 0.35,
            local_rebuild_rings: 2,
        }
    }
}

impl TearingComponent {
    pub fn validate(self) -> Result<(), &'static str> {
        if self.event_capacity == 0
            || self.event_capacity > 1_048_576
            || self.cluster_size == 0
            || self.local_rebuild_rings > 8
            || !self.yield_threshold.is_finite()
            || self.yield_threshold <= 1.0
            || !self.yield_rate.is_finite()
            || self.yield_rate < 0.0
            || !self.tear_threshold.is_finite()
            || self.tear_threshold <= self.yield_threshold
            || !self.min_dm_scale.is_finite()
            || self.min_dm_scale <= 0.0
            || !self.weakening_start.is_finite()
            || self.weakening_start <= 1.0
            || !self.weakening_rate.is_finite()
            || self.weakening_rate < 0.0
            || !self.min_strength.is_finite()
            || self.min_strength <= 1.0
            || self.min_strength > self.tear_threshold
            || !self.bending_stiffness.is_finite()
            || self.bending_stiffness < 0.0
            || !self.reserve_ratio.is_finite()
            || !(0.0..=4.0).contains(&self.reserve_ratio)
        {
            return Err("invalid tearing component");
        }
        Ok(())
    }

    pub fn prepare(self, mesh: &PreparedMesh) -> Result<PreparedDamage, String> {
        self.validate().map_err(|error| error.to_owned())?;
        PreparedDamage::from_mesh(mesh, self, None, &BTreeMap::new())
    }

    pub fn tear_params(self, mesh: &PreparedMesh, dt: f32) -> TearParams {
        TearParams {
            num_faces: mesh.faces.len() as u32,
            num_hinges: mesh.hinges.len() as u32,
            num_edges: mesh.edges.len() as u32,
            mode: self.mode as u32,
            enable_tear: u32::from(self.enable_tearing),
            enable_plastic: u32::from(self.enable_plasticity),
            max_events: self.event_capacity,
            _p0: 0,
            yield_thresh: self.yield_threshold,
            yield_rate: self.yield_rate,
            tear_thresh: self.tear_threshold,
            min_dm_scale: self.min_dm_scale,
            weakening_start: self.weakening_start,
            weakening_rate: self.weakening_rate,
            min_strength: self.min_strength,
            dt,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreparedDamage {
    pub component: TearingComponent,
    /// [v0, v1, incident_face0, incident_face1]
    pub edge_meta: Vec<[u32; 4]>,
    /// [rest_length, accumulated_damage, effective_strength, undamaged_hinge_weight]
    pub edge_data: Vec<[f32; 4]>,
    /// [hinge_index_or_u32_max, fracture_state]
    pub edge_aux: Vec<[u32; 2]>,
}

impl PreparedDamage {
    fn from_mesh(
        mesh: &PreparedMesh,
        component: TearingComponent,
        material_vertex: Option<&[u32]>,
        history: &BTreeMap<(u32, u32), f32>,
    ) -> Result<Self, String> {
        component.validate().map_err(|error| error.to_owned())?;
        if mesh.faces.is_empty() || mesh.edges.is_empty() {
            return Err("tearing requires a cloth mesh with faces and edges".into());
        }
        if !mesh.tets.is_empty() || !mesh.rod_segs.is_empty() {
            return Err(
                "cloth tearing cannot be mixed with tet/rod topology in one instance".into(),
            );
        }
        if mesh.face_area.len() != mesh.faces.len()
            || mesh.face_dm_inv.len() != mesh.faces.len()
            || mesh.hinge_weight.len() != mesh.hinges.len()
        {
            return Err("invalid cloth arrays for tearing".into());
        }
        let lineage: Vec<u32> = material_vertex
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| (0..mesh.positions.len() as u32).collect());
        if lineage.len() != mesh.positions.len() {
            return Err("material vertex lineage mismatch".into());
        }

        let mut incidents = BTreeMap::<(u32, u32), Vec<u32>>::new();
        for (face_index, face) in mesh.faces.iter().copied().enumerate() {
            if face[3] != 0 || mesh.face_area[face_index] <= 0.0 {
                continue;
            }
            for (a, b) in [(face[0], face[1]), (face[1], face[2]), (face[2], face[0])] {
                incidents
                    .entry(edge_key(a, b))
                    .or_default()
                    .push(face_index as u32);
            }
        }
        let mut hinge_by_edge = BTreeMap::new();
        for (index, hinge) in mesh.hinges.iter().copied().enumerate() {
            hinge_by_edge.insert(edge_key(hinge[2], hinge[3]), index as u32);
        }

        let mut edge_meta = Vec::with_capacity(mesh.edges.len());
        let mut edge_data = Vec::with_capacity(mesh.edges.len());
        let mut edge_aux = Vec::with_capacity(mesh.edges.len());
        for &edge in &mesh.edges {
            let key = edge_key(edge[0], edge[1]);
            let faces = incidents.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            if faces.len() > 2 {
                return Err("nonmanifold cloth edge in tearing topology".into());
            }
            let p0 = mesh
                .rest_pos
                .get(edge[0] as usize)
                .ok_or("edge rest vertex out of range")?;
            let p1 = mesh
                .rest_pos
                .get(edge[1] as usize)
                .ok_or("edge rest vertex out of range")?;
            let dx = f64::from(p1[0] - p0[0]);
            let dy = f64::from(p1[1] - p0[1]);
            let dz = f64::from(p1[2] - p0[2]);
            let rest = (dx * dx + dy * dy + dz * dz).sqrt();
            if !rest.is_finite() || rest <= 1.0e-8 {
                return Err("degenerate tearing edge".into());
            }

            let source_key = edge_key(lineage[edge[0] as usize], lineage[edge[1] as usize]);
            let damage = history
                .get(&source_key)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let strength =
                (component.tear_threshold * (1.0 - 0.65 * damage)).max(component.min_strength);

            let hinge_index = hinge_by_edge.get(&key).copied().unwrap_or(INVALID);
            let original_hinge_weight = if hinge_index == INVALID {
                0.0
            } else {
                mesh.hinge_weight[hinge_index as usize]
            };
            edge_meta.push([
                edge[0],
                edge[1],
                faces.first().copied().unwrap_or(INVALID),
                faces.get(1).copied().unwrap_or(INVALID),
            ]);
            edge_data.push([rest as f32, damage, strength, original_hinge_weight]);
            edge_aux.push([hinge_index, 0]);
        }

        Ok(Self {
            component,
            edge_meta,
            edge_data,
            edge_aux,
        })
    }

    pub fn event_words(&self) -> usize {
        EVENT_HEADER_WORDS + self.component.event_capacity as usize * EVENT_WORDS
    }

    pub fn tear_params(&self, mesh: &PreparedMesh, dt: f32) -> TearParams {
        self.component.tear_params(mesh, dt)
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageEventKind {
    FaceDisabled = 1,
    EdgeBroken = 2,
    HingeDisabled = 3,
    PlasticUpdate = 4,
}

impl TryFrom<u32> for DamageEventKind {
    type Error = &'static str;
    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::FaceDisabled),
            2 => Ok(Self::EdgeBroken),
            3 => Ok(Self::HingeDisabled),
            4 => Ok(Self::PlasticUpdate),
            _ => Err("unknown damage event kind"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageEvent {
    pub kind: DamageEventKind,
    pub index: u32,
    pub a: u32,
    pub b: u32,
    pub payload: [u32; 4],
}

impl DamageEvent {
    pub fn payload_f32(self) -> [f32; 4] {
        self.payload.map(f32::from_bits)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DamageEventBatch {
    pub events: Vec<DamageEvent>,
    pub overflowed: bool,
    pub generation: u32,
    pub reported_count: u32,
}

impl DamageEventBatch {
    pub fn decode(words: &[u32], capacity: u32) -> Result<Self, &'static str> {
        let needed = EVENT_HEADER_WORDS
            .checked_add(capacity as usize * EVENT_WORDS)
            .ok_or("damage event size overflow")?;
        if words.len() < needed {
            return Err("damage event buffer too small");
        }
        let reported_count = words[0];
        let count = reported_count.min(capacity) as usize;
        let mut events = Vec::with_capacity(count);
        for slot in 0..count {
            let base = EVENT_HEADER_WORDS + slot * EVENT_WORDS;
            events.push(DamageEvent {
                kind: DamageEventKind::try_from(words[base])?,
                index: words[base + 1],
                a: words[base + 2],
                b: words[base + 3],
                payload: words[base + 4..base + 8].try_into().unwrap(),
            });
        }
        Ok(Self {
            events,
            overflowed: words[1] != 0 || reported_count > capacity,
            generation: words[2],
            reported_count,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DamageRuntimeSnapshot {
    pub positions: Vec<[f32; 4]>,
    pub velocities: Vec<[f32; 4]>,
    pub face_dm_inv: Vec<[f32; 4]>,
    pub face_area: Vec<f32>,
    pub hinge_weight: Vec<f32>,
    pub edge_data: Vec<[f32; 4]>,
}

#[derive(Clone, Debug)]
pub struct DamageReadback {
    pub events: DamageEventBatch,
    pub runtime: DamageRuntimeSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DynamicTopologyCapacity {
    pub vertices: usize,
    pub faces: usize,
    pub edges: usize,
    pub hinges: usize,
    pub clusters: usize,
    pub supers: usize,
}

impl DynamicTopologyCapacity {
    pub fn from_mesh(mesh: &PreparedMesh, reserve_ratio: f32) -> Self {
        let reserve = |value: usize| {
            let extra = (value as f64 * f64::from(reserve_ratio)).ceil() as usize;
            value.saturating_add(extra).max(value)
        };
        Self {
            vertices: reserve(mesh.positions.len()),
            faces: reserve(mesh.faces.len()),
            edges: reserve(mesh.edges.len()),
            hinges: reserve(mesh.hinges.len()),
            clusters: reserve(mesh.coarse.inv_size.len()),
            supers: reserve(mesh.super_graph.inv_size.len()),
        }
    }

    pub fn ensure(&mut self, mesh: &PreparedMesh) -> bool {
        let mut grew = false;
        fn grow(slot: &mut usize, need: usize, grew: &mut bool) {
            if need <= *slot {
                return;
            }
            let geometric = slot.saturating_add((*slot / 2).max(1));
            *slot = need.max(geometric);
            *grew = true;
        }
        grow(&mut self.vertices, mesh.positions.len(), &mut grew);
        grow(&mut self.faces, mesh.faces.len(), &mut grew);
        grow(&mut self.edges, mesh.edges.len(), &mut grew);
        grow(&mut self.hinges, mesh.hinges.len(), &mut grew);
        grow(&mut self.clusters, mesh.coarse.inv_size.len(), &mut grew);
        grow(&mut self.supers, mesh.super_graph.inv_size.len(), &mut grew);
        grew
    }
}

#[derive(Clone, Debug)]
pub struct TopologyUpdate {
    pub changed: bool,
    pub generation: u64,
    pub new_vertices: usize,
    pub dirty_vertices: Vec<u32>,
    pub render_indices: Vec<u32>,
    /// Current vertex -> original material vertex. Use it to duplicate UVs,
    /// material attributes and kinematic pin targets after a split.
    pub vertex_lineage: Vec<u32>,
    pub velocities: Vec<[f32; 4]>,
    pub capacity: DynamicTopologyCapacity,
    pub capacity_grew: bool,
}

#[derive(Clone, Debug)]
pub struct DynamicClothTopology {
    mesh: PreparedMesh,
    component: TearingComponent,
    material_vertex: Vec<u32>,
    damage_history: BTreeMap<(u32, u32), f32>,
    pending_broken_edges: BTreeSet<(u32, u32)>,
    render_indices: Vec<u32>,
    generation: u64,
    capacity: DynamicTopologyCapacity,
}

impl DynamicClothTopology {
    pub fn new(mesh: PreparedMesh, component: TearingComponent) -> Result<Self, String> {
        component.validate().map_err(|error| error.to_owned())?;
        component.prepare(&mesh)?;
        let material_vertex = (0..mesh.positions.len() as u32).collect();
        let render_indices = active_render_indices(&mesh);
        let capacity = DynamicTopologyCapacity::from_mesh(&mesh, component.reserve_ratio);
        Ok(Self {
            mesh,
            component,
            material_vertex,
            damage_history: BTreeMap::new(),
            pending_broken_edges: BTreeSet::new(),
            render_indices,
            generation: 0,
            capacity,
        })
    }

    pub fn mesh(&self) -> &PreparedMesh {
        &self.mesh
    }
    pub fn render_indices(&self) -> &[u32] {
        &self.render_indices
    }
    pub fn vertex_lineage(&self) -> &[u32] {
        &self.material_vertex
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn capacity(&self) -> DynamicTopologyCapacity {
        self.capacity
    }

    pub fn expand_pin_targets(
        &self,
        source_targets: &[[f32; 4]],
    ) -> Result<Vec<[f32; 4]>, &'static str> {
        if self
            .material_vertex
            .iter()
            .any(|&source| source as usize >= source_targets.len())
        {
            return Err("pin target source count is smaller than material lineage");
        }
        Ok(self
            .material_vertex
            .iter()
            .map(|&source| source_targets[source as usize])
            .collect())
    }

    pub fn prepare_damage(&self) -> Result<PreparedDamage, String> {
        PreparedDamage::from_mesh(
            &self.mesh,
            self.component,
            Some(&self.material_vertex),
            &self.damage_history,
        )
    }

    /// Structural events are emitted at most once per face, edge or hinge
    /// between topology rebuilds. Reserve the complete bound, not a rate guess.
    /// Plastic state remains GPU-resident and is captured on structural change.
    pub fn prepare_streaming_damage(&self) -> Result<PreparedDamage, String> {
        let mut prepared = self.prepare_damage()?;
        let bound = self
            .mesh
            .faces
            .len()
            .checked_add(self.mesh.edges.len())
            .and_then(|n| n.checked_add(self.mesh.hinges.len()))
            .ok_or("structural damage event capacity overflow")?;
        let bound =
            u32::try_from(bound).map_err(|_| "structural damage event capacity overflow")?;
        prepared.component.event_capacity = prepared.component.event_capacity.max(bound);
        prepared.component.validate().map_err(str::to_owned)?;
        Ok(prepared)
    }

    pub fn apply_readback(&mut self, readback: &DamageReadback) -> Result<TopologyUpdate, String> {
        self.validate_runtime(&readback.runtime)?;
        if readback.events.overflowed {
            return Err("damage event buffer overflowed; increase event_capacity".into());
        }

        // Mirror persistent GPU state first. This preserves accumulated
        // elastoplastic Dm^-1 across a later topology rebuild.
        self.mesh.positions.clone_from(&readback.runtime.positions);
        self.mesh
            .face_dm_inv
            .clone_from(&readback.runtime.face_dm_inv);
        self.mesh.face_area.clone_from(&readback.runtime.face_area);
        self.mesh
            .hinge_weight
            .clone_from(&readback.runtime.hinge_weight);

        for (edge_index, &edge) in self.mesh.edges.iter().enumerate() {
            let source = edge_key(
                self.material_vertex[edge[0] as usize],
                self.material_vertex[edge[1] as usize],
            );
            self.damage_history
                .entry(source)
                .and_modify(|damage| {
                    *damage = damage.max(readback.runtime.edge_data[edge_index][1])
                })
                .or_insert(readback.runtime.edge_data[edge_index][1]);
        }

        let mut broken = BTreeSet::new();
        for event in &readback.events.events {
            match event.kind {
                DamageEventKind::PlasticUpdate => {
                    let index = event.index as usize;
                    if index < self.mesh.face_dm_inv.len() {
                        self.mesh.face_dm_inv[index] = event.payload_f32();
                    }
                }
                DamageEventKind::FaceDisabled => {
                    let index = event.index as usize;
                    if index < self.mesh.faces.len() {
                        self.mesh.faces[index][3] = 1;
                        self.mesh.face_area[index] = 0.0;
                    }
                }
                DamageEventKind::HingeDisabled => {
                    let index = event.index as usize;
                    if index < self.mesh.hinge_weight.len() {
                        self.mesh.hinge_weight[index] = 0.0;
                    }
                }
                DamageEventKind::EdgeBroken => {
                    if event.a as usize >= self.mesh.positions.len()
                        || event.b as usize >= self.mesh.positions.len()
                    {
                        return Err("edge fracture event out of range".into());
                    }
                    let key = edge_key(event.a, event.b);
                    broken.insert(key);
                    let source = edge_key(
                        self.material_vertex[event.a as usize],
                        self.material_vertex[event.b as usize],
                    );
                    self.pending_broken_edges.insert(source);
                    self.damage_history.insert(source, 1.0);
                }
            }
        }

        if self.component.mode == TearingMode::DynamicVertexSplit && !broken.is_empty() {
            let pending = self.current_pending_edges();
            let update = self.split_edges(&pending, &readback.runtime.velocities)?;
            if update.changed {
                self.retain_pending_interior_material_edges();
            }
            Ok(update)
        } else {
            self.render_indices = active_render_indices(&self.mesh);
            Ok(TopologyUpdate {
                changed: !readback.events.events.is_empty(),
                generation: self.generation,
                new_vertices: 0,
                dirty_vertices: Vec::new(),
                render_indices: self.render_indices.clone(),
                vertex_lineage: self.material_vertex.clone(),
                velocities: readback.runtime.velocities.clone(),
                capacity: self.capacity,
                capacity_grew: false,
            })
        }
    }

    fn current_pending_edges(&self) -> BTreeSet<(u32, u32)> {
        self.mesh
            .edges
            .iter()
            .copied()
            .filter_map(|edge| {
                let source = edge_key(
                    self.material_vertex[edge[0] as usize],
                    self.material_vertex[edge[1] as usize],
                );
                self.pending_broken_edges
                    .contains(&source)
                    .then_some(edge_key(edge[0], edge[1]))
            })
            .collect()
    }

    fn retain_pending_interior_material_edges(&mut self) {
        let mut incidence = BTreeMap::<(u32, u32), u32>::new();
        for (face_index, face) in self.mesh.faces.iter().copied().enumerate() {
            if face[3] != 0 || self.mesh.face_area[face_index] <= 0.0 {
                continue;
            }
            for (a, b) in [(face[0], face[1]), (face[1], face[2]), (face[2], face[0])] {
                *incidence.entry(edge_key(a, b)).or_default() += 1;
            }
        }
        let mut still_interior = BTreeSet::new();
        for (&edge, &count) in &incidence {
            if count < 2 {
                continue;
            }
            let source = edge_key(
                self.material_vertex[edge.0 as usize],
                self.material_vertex[edge.1 as usize],
            );
            still_interior.insert(source);
        }
        self.pending_broken_edges
            .retain(|source| still_interior.contains(source));
    }

    fn validate_runtime(&self, runtime: &DamageRuntimeSnapshot) -> Result<(), String> {
        if runtime.positions.len() != self.mesh.positions.len()
            || runtime.velocities.len() != self.mesh.positions.len()
            || runtime.face_dm_inv.len() != self.mesh.faces.len()
            || runtime.face_area.len() != self.mesh.faces.len()
            || runtime.hinge_weight.len() != self.mesh.hinges.len()
            || runtime.edge_data.len() != self.mesh.edges.len()
        {
            return Err("damage runtime snapshot topology mismatch".into());
        }
        if runtime.positions.iter().flatten().any(|v| !v.is_finite())
            || runtime.velocities.iter().flatten().any(|v| !v.is_finite())
            || runtime.face_dm_inv.iter().flatten().any(|v| !v.is_finite())
            || runtime.face_area.iter().any(|v| !v.is_finite())
            || runtime.hinge_weight.iter().any(|v| !v.is_finite())
            || runtime.edge_data.iter().flatten().any(|v| !v.is_finite())
        {
            return Err("damage runtime snapshot contains non-finite values".into());
        }
        Ok(())
    }

    fn split_edges(
        &mut self,
        broken: &BTreeSet<(u32, u32)>,
        old_velocities: &[[f32; 4]],
    ) -> Result<TopologyUpdate, String> {
        let old_vertex_count = self.mesh.positions.len();
        let old_coarse = self.mesh.coarse.clone();
        let old_super = self.mesh.super_graph.clone();
        let old_faces = self.mesh.faces.clone();
        let active: Vec<bool> = old_faces
            .iter()
            .enumerate()
            .map(|(i, face)| face[3] == 0 && self.mesh.face_area[i] > 0.0)
            .collect();

        let mut edge_faces = BTreeMap::<(u32, u32), Vec<usize>>::new();
        let mut incident = vec![Vec::<usize>::new(); old_vertex_count];
        for (face_index, face) in old_faces.iter().copied().enumerate() {
            if !active[face_index] {
                continue;
            }
            let tri = [face[0], face[1], face[2]];
            for &vertex in &tri {
                incident[vertex as usize].push(face_index);
            }
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                edge_faces
                    .entry(edge_key(a, b))
                    .or_default()
                    .push(face_index);
            }
        }

        let mut face_vertex_remap = BTreeMap::<(usize, u32), u32>::new();
        let mut source_for_new = Vec::<u32>::new();
        let mut dirty = BTreeSet::<u32>::new();

        for vertex in 0..old_vertex_count as u32 {
            let faces = &incident[vertex as usize];
            if faces.len() < 2 {
                continue;
            }

            let mut local_index = BTreeMap::new();
            for (index, &face) in faces.iter().enumerate() {
                local_index.insert(face, index);
            }
            let mut parent: Vec<usize> = (0..faces.len()).collect();

            for &face_index in faces {
                let face = old_faces[face_index];
                let tri = [face[0], face[1], face[2]];
                for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                    if a != vertex && b != vertex {
                        continue;
                    }
                    let key = edge_key(a, b);
                    if broken.contains(&key) {
                        continue;
                    }
                    if let Some(neighbors) = edge_faces.get(&key) {
                        for &other in neighbors {
                            if let (Some(&ia), Some(&ib)) =
                                (local_index.get(&face_index), local_index.get(&other))
                            {
                                union(&mut parent, ia, ib);
                            }
                        }
                    }
                }
            }

            let mut components = BTreeMap::<usize, Vec<usize>>::new();
            for (local, &face_index) in faces.iter().enumerate() {
                let root = find(&mut parent, local);
                components.entry(root).or_default().push(face_index);
            }
            if components.len() <= 1 {
                continue;
            }

            dirty.insert(vertex);
            let source = vertex as usize;
            let original_position = self.mesh.positions[source];
            let original_rest = self.mesh.rest_pos[source];
            let original_pin = self.mesh.pinned[source];
            let original_lineage = self.material_vertex[source];
            let original_mass = original_position[3];

            let component_faces: Vec<Vec<usize>> = components.into_values().collect();
            let weights: Vec<f32> = component_faces
                .iter()
                .map(|faces| {
                    faces
                        .iter()
                        .map(|&face| self.mesh.face_area[face].max(0.0))
                        .sum()
                })
                .collect();
            let weight_sum: f32 = weights.iter().sum();
            let equal_mass = original_mass / component_faces.len() as f32;

            for (component_index, faces) in component_faces.into_iter().enumerate() {
                let component_mass = if weight_sum > 1.0e-12 {
                    original_mass * weights[component_index] / weight_sum
                } else {
                    equal_mass
                };
                let target = if component_index == 0 {
                    self.mesh.positions[source][3] = component_mass;
                    vertex
                } else {
                    let next = u32::try_from(self.mesh.positions.len())
                        .map_err(|_| "dynamic cloth vertex index overflow")?;
                    let mut position = original_position;
                    position[3] = component_mass;
                    self.mesh.positions.push(position);
                    self.mesh.rest_pos.push(original_rest);
                    self.mesh.pinned.push(original_pin);
                    self.material_vertex.push(original_lineage);
                    source_for_new.push(vertex);
                    dirty.insert(next);
                    next
                };
                for face_index in faces {
                    face_vertex_remap.insert((face_index, vertex), target);
                }
            }
        }

        if source_for_new.is_empty() {
            // A single broken edge is a valid crack tip and may not yet split a
            // vertex fan. The broken hinge is still disabled on the GPU; once a
            // crack propagates through a second edge the internal tip vertex splits.
            self.render_indices = active_render_indices(&self.mesh);
            return Ok(TopologyUpdate {
                changed: false,
                generation: self.generation,
                new_vertices: 0,
                dirty_vertices: dirty.into_iter().collect(),
                render_indices: self.render_indices.clone(),
                vertex_lineage: self.material_vertex.clone(),
                velocities: old_velocities.to_vec(),
                capacity: self.capacity,
                capacity_grew: false,
            });
        }

        for (face_index, face) in self.mesh.faces.iter_mut().enumerate() {
            for slot in 0..3 {
                if let Some(&mapped) = face_vertex_remap.get(&(face_index, face[slot])) {
                    face[slot] = mapped;
                }
            }
        }

        let mut velocities = old_velocities.to_vec();
        for &source in &source_for_new {
            velocities.push(old_velocities[source as usize]);
        }

        // Include neighboring rings so clusters around the crack can adapt
        // without globally reclustering the entire fine graph.
        let old_fine = self.mesh.fine.clone();
        expand_dirty(&old_fine, &mut dirty, self.component.local_rebuild_rings);

        rebuild_cloth_connectivity(
            &mut self.mesh,
            self.component,
            &old_coarse,
            &old_super,
            &mut dirty,
        )?;
        expand_dirty(&self.mesh.fine, &mut dirty, 1);

        self.mesh.render_to_physics = (0..self.mesh.positions.len() as u32).collect();
        self.render_indices = active_render_indices(&self.mesh);
        self.generation = self.generation.saturating_add(1);
        let capacity_grew = self.capacity.ensure(&self.mesh);

        Ok(TopologyUpdate {
            changed: true,
            generation: self.generation,
            new_vertices: self.mesh.positions.len() - old_vertex_count,
            dirty_vertices: dirty.into_iter().collect(),
            render_indices: self.render_indices.clone(),
            vertex_lineage: self.material_vertex.clone(),
            velocities,
            capacity: self.capacity,
            capacity_grew,
        })
    }
}

fn rebuild_cloth_connectivity(
    mesh: &mut PreparedMesh,
    component: TearingComponent,
    old_coarse: &ClusterGraph,
    old_super: &ClusterGraph,
    dirty: &mut BTreeSet<u32>,
) -> Result<(), String> {
    let n = mesh.positions.len();
    let mut adjacency = vec![BTreeSet::<u32>::new(); n];
    let mut edge_map = BTreeMap::<(u32, u32), Vec<(u32, f64)>>::new();
    let mut length_sum = 0.0f64;

    for (face_index, face) in mesh.faces.iter().copied().enumerate() {
        if face[3] != 0 || mesh.face_area[face_index] <= 0.0 {
            continue;
        }
        let tri = [face[0], face[1], face[2]];
        let area = f64::from(mesh.face_area[face_index]).max(1.0e-12);
        for (a, b, opposite) in [
            (tri[0], tri[1], tri[2]),
            (tri[1], tri[2], tri[0]),
            (tri[2], tri[0], tri[1]),
        ] {
            adjacency[a as usize].insert(b);
            adjacency[b as usize].insert(a);
            edge_map
                .entry(edge_key(a, b))
                .or_default()
                .push((opposite, area));
        }
    }

    mesh.edges.clear();
    mesh.hinges.clear();
    mesh.hinge_weight.clear();
    for (&(a, b), incidents) in &edge_map {
        if incidents.len() > 2 {
            return Err("dynamic tear produced nonmanifold edge".into());
        }
        mesh.edges.push([a, b]);
        let pa = mesh.rest_pos[a as usize];
        let pb = mesh.rest_pos[b as usize];
        let dx = f64::from(pb[0] - pa[0]);
        let dy = f64::from(pb[1] - pa[1]);
        let dz = f64::from(pb[2] - pa[2]);
        let len2 = dx * dx + dy * dy + dz * dz;
        length_sum += len2.sqrt();
        if let [(left, area_left), (right, area_right)] = incidents.as_slice() {
            mesh.hinges.push([*left, *right, a, b]);
            mesh.hinge_weight.push(
                (component.bending_stiffness * 3.0 * len2 / (area_left + area_right).max(1.0e-12))
                    as f32,
            );
        }
    }
    if mesh.edges.is_empty() {
        return Err("dynamic tear removed all cloth edges".into());
    }

    mesh.avg_edge = Some(length_sum / mesh.edges.len() as f64);
    mesh.rest_excl_r2 = (mesh.avg_edge.unwrap() * 2.35).powi(2);
    mesh.fine = Csr::from_sets(adjacency).map_err(|error| error.to_owned())?;

    // New duplicated vertices are included in dirty. rebuild_local preserves
    // untouched old cluster membership and reclusters only crack-adjacent clusters.
    mesh.coarse =
        ClusterGraph::rebuild_local(old_coarse, &mesh.fine, dirty, component.cluster_size)
            .map_err(|error| error.to_owned())?;

    // Project untouched new coarse clusters back to their previous super IDs,
    // then locally rebuild only super-clusters touched by the crack neighborhood.
    let mut projected_super_ids = vec![u32::MAX; mesh.coarse.inv_size.len()];
    for vertex in 0..old_coarse.id.len().min(mesh.coarse.id.len()) {
        if dirty.contains(&(vertex as u32)) {
            continue;
        }
        let old_cluster = old_coarse.id[vertex] as usize;
        let new_cluster = mesh.coarse.id[vertex] as usize;
        if let Some(&super_id) = old_super.id.get(old_cluster) {
            match projected_super_ids[new_cluster] {
                u32::MAX => projected_super_ids[new_cluster] = super_id,
                existing if existing == super_id => {}
                _ => projected_super_ids[new_cluster] = u32::MAX,
            }
        }
    }
    let mut dirty_coarse = BTreeSet::new();
    for &vertex in dirty.iter() {
        if let Some(&cluster) = mesh.coarse.id.get(vertex as usize) {
            dirty_coarse.insert(cluster);
        }
    }
    for (cluster, &old_super_id) in projected_super_ids.iter().enumerate() {
        if old_super_id == u32::MAX {
            dirty_coarse.insert(cluster as u32);
        }
    }
    let projected_super = ClusterGraph {
        id: projected_super_ids,
        inv_size: old_super.inv_size.clone(),
        adjacency: old_super.adjacency.clone(),
    };
    mesh.super_graph = ClusterGraph::rebuild_local(
        &projected_super,
        &mesh.coarse.adjacency,
        &dirty_coarse,
        component.cluster_size,
    )
    .map_err(|error| error.to_owned())?;
    Ok(())
}

fn active_render_indices(mesh: &PreparedMesh) -> Vec<u32> {
    let mut indices = Vec::with_capacity(mesh.faces.len() * 3);
    for (index, face) in mesh.faces.iter().copied().enumerate() {
        if face[3] == 0 && mesh.face_area.get(index).copied().unwrap_or(0.0) > 0.0 {
            indices.extend_from_slice(&face[..3]);
        }
    }
    indices
}

fn expand_dirty(csr: &Csr, dirty: &mut BTreeSet<u32>, rings: u32) {
    let mut frontier: Vec<u32> = dirty.iter().copied().collect();
    for _ in 0..rings {
        let mut next = Vec::new();
        for vertex in frontier {
            if vertex as usize + 1 >= csr.row_ptr.len() {
                continue;
            }
            for &neighbor in csr.row(vertex as usize) {
                if dirty.insert(neighbor) {
                    next.push(neighbor);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
}

fn edge_key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    let root = {
        let mut r = x;
        while parent[r] != r {
            r = parent[r];
        }
        r
    };
    while parent[x] != x {
        let next = parent[x];
        parent[x] = root;
        x = next;
    }
    root
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let ra = find(parent, a);
    let rb = find(parent, b);
    if ra != rb {
        let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
        parent[hi] = lo;
    }
}
