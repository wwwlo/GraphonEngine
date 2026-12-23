//! Resident terrain replaces authored OBBs as a unit. The worker only owns immutable
//! mesh snapshots; no unfinished result, including one from a previous scene, is published.
use super::{MeshId, MeshLibrary, RenderSnapshot, Renderer};
use graphon_sdf::terrain::{TerrainConfig, TerrainField, TerrainInput};
use std::collections::{BTreeMap, HashSet};
use std::sync::{mpsc, Arc};

#[derive(Clone, Debug, Default)]
pub struct TerrainSdfStatus {
    pub ready: bool,
    pub pending: bool,
    pub owners: u32,
    pub replaced_obbs: u32,
    pub tiles: u32,
    /// Resident terrain payload, excluding the existing geometry BVH/material ABI.
    pub bytes: u64,
    pub reason: Option<String>,
}

const DISABLED_PROXY: TerrainSdfStatus = TerrainSdfStatus {
    ready: false,
    pending: false,
    owners: 0,
    replaced_obbs: 0,
    tiles: 0,
    bytes: 0,
    reason: None,
};

pub(super) type Bounds = ([f32; 3], [f32; 3]);
type BoundsBits = ([u32; 3], [u32; 3]);

impl Renderer {
    pub fn terrain_sdf_status(&self) -> &TerrainSdfStatus {
        if self.terrain_sdf.proxy_requested {
            &self.terrain_sdf.status
        } else {
            &DISABLED_PROXY
        }
    }
}

/// Explicit DCC mesh-role convention. Never infer terrain from folder, material,
/// shadow flags or a substring: the same Blender asset may contain water/props.
pub(super) fn terrain_name(name: &str) -> bool {
    let Some((path, part)) = name.strip_prefix("file:").and_then(|s| s.rsplit_once('#')) else {
        return false;
    };
    if path.is_empty() || path.contains('#') {
        return false;
    }
    let part = part.strip_prefix('_').unwrap_or(part);
    let Some(suffix) = part.strip_prefix("Terrain") else {
        return false;
    };
    suffix.is_empty()
        || suffix
            .strip_prefix('.')
            .is_some_and(|s| s.len() == 3 && s.bytes().all(|c| c.is_ascii_digit()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    instance: u32,
    object: u64,
    mesh: MeshId,
    name: String,
    generation: u64,
    transform: [u32; 16],
    boxes: u32,
    bounds: Option<BoundsBits>,
}

fn sources(snapshot: &RenderSnapshot, deformed: &HashSet<MeshId>) -> Vec<Source> {
    let mut result = Vec::new();
    for (index, inst) in snapshot.instances.iter().enumerate() {
        let m = &inst.material;
        if inst.mesh.0 <= MeshId::BLADE.0
            || m.forward
            || !m.base_pass
            || inst.transparent
            || inst.section != 0
            || inst.lod_override.is_some_and(|lod| lod != 0)
            || m.tess.is_some()
            || !inst.morph_weights.is_empty()
            || deformed.contains(&inst.mesh)
        {
            continue;
        }
        let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
            continue;
        };
        if !terrain_name(&asset.name)
            || asset.skin.is_some()
            || asset.morphs.is_some()
            || asset.surface_count() != 1
        {
            continue;
        }
        // No source triangles for an arbitrary GPU-deformed surface. A renamed or
        // unsupported authoring representation keeps the original per-object proxies.
        if m.shader != 0
            && !snapshot
                .surface_graphs
                .iter()
                .filter(|g| g.uid == m.shader)
                .any(|g| {
                    g.code.is_none()
                        && !g.graph.has_vertex_deformation()
                        && g.params_key == m.sg_params_key
                        && crate::shader_graph::ShaderGraph::static_hash_of(&g.statics)
                            == m.sg_statics_key
                })
        {
            continue;
        }
        result.push(Source {
            instance: index as u32,
            object: inst.object_id,
            mesh: inst.mesh,
            name: asset.name.clone(),
            generation: asset.generation,
            transform: inst.model.to_cols_array().map(f32::to_bits),
            boxes: asset.obb_k.len().max(1) as u32,
            bounds: crate::raytracing::world_bounds(
                inst.model,
                asset.aabb_min.into(),
                asset.aabb_max.into(),
            )
            .map(|(lo, hi)| {
                (
                    lo.to_array().map(f32::to_bits),
                    hi.to_array().map(f32::to_bits),
                )
            }),
        });
    }
    result
}

/// Dirty geometry is a multiset, not an array of transient instance slots. Reordering
/// identical terrain is not a distance change; duplicate/removal and revision changes are.
fn changed_footprints(before: &[Source], after: &[Source]) -> Option<Vec<Bounds>> {
    fn counts(
        src: &[Source],
    ) -> BTreeMap<(u64, u32, &str, u64, [u32; 16], Option<BoundsBits>), usize> {
        let mut map = BTreeMap::new();
        for s in src {
            *map.entry((
                s.object,
                s.mesh.0,
                s.name.as_str(),
                s.generation,
                s.transform,
                s.bounds,
            ))
            .or_default() += 1;
        }
        map
    }
    let old = counts(before);
    let new = counts(after);
    let mut dirty = std::collections::BTreeSet::new();
    for (key, n) in old.iter().chain(new.iter()) {
        if old.get(key) != new.get(key) && *n != 0 {
            dirty.insert(key.5?);
        }
    }
    Some(
        dirty
            .into_iter()
            .map(|(lo, hi)| (lo.map(f32::from_bits), hi.map(f32::from_bits)))
            .collect(),
    )
}

pub(super) struct Prepared {
    pub field: Arc<TerrainField>,
    /// Only owners with a fully validated tile set can appear here.
    pub owners: BTreeMap<u32, Vec<usize>>,
    pub replaced_obbs: u32,
}
impl Prepared {
    fn bake(meshes: &MeshLibrary, src: &[Source]) -> Result<Self, String> {
        let config = TerrainConfig::default();
        // Reject clearly over-budget scenes before allocating a second copy of positions.
        // Packed triangles alone require three vec4; the cooker checks its actual total
        // (headers, halo, ownership and SDF) independently.
        let (position_bytes, triangle_bytes) = src.iter().fold((0usize, 0usize), |(v, t), s| {
            let mesh = &meshes.asset(s.mesh).cpu;
            (
                v.saturating_add(mesh.vertices.len().saturating_mul(12)),
                t.saturating_add(mesh.indices.len().saturating_mul(16)),
            )
        });
        if position_bytes > config.max_bytes || triangle_bytes > config.max_bytes {
            return Err("terrain source exceeds the CPU/bake budget".into());
        }
        let positions = src
            .iter()
            .map(|s| {
                meshes
                    .asset(s.mesh)
                    .cpu
                    .vertices
                    .iter()
                    .map(|v| [v[0], v[1], v[2]])
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let inputs = src
            .iter()
            .zip(&positions)
            .map(|(s, pos)| TerrainInput {
                owner: s.instance,
                identity: &s.name,
                revision: s.generation,
                transform: glam::Mat4::from_cols_array(&s.transform.map(f32::from_bits)),
                positions: pos,
                indices: &meshes.asset(s.mesh).cpu.indices,
            })
            .collect::<Vec<_>>();
        let field = TerrainField::bake(&inputs, config).map_err(|e| e.to_string())?;
        field.validate().map_err(|e| e.to_string())?;
        let mut owners = BTreeMap::<u32, Vec<usize>>::new();
        for (i, tile) in field.tiles.iter().enumerate() {
            owners.entry(tile.owner).or_default().push(i);
        }
        if src.is_empty()
            || owners.len() != src.len()
            || src.iter().any(|s| !owners.contains_key(&s.instance))
        {
            return Err("baked tile coverage does not match the requested owners".into());
        }
        Ok(Self {
            field: Arc::new(field),
            owners,
            replaced_obbs: src.iter().map(|s| s.boxes).sum(),
        })
    }
}

struct Pending {
    generation: u64,
    rx: mpsc::Receiver<Result<Prepared, String>>,
}

#[derive(Default)]
pub(super) struct TerrainCache {
    scanned: Option<(u64, bool)>,
    scene: Option<u64>,
    journal: Option<(u64, u64, u64)>,
    journal_token: u64,
    dirty: Option<Vec<Bounds>>,
    pub proxy_requested: bool,
    proxy_failed: bool,
    desired: Vec<Source>,
    generation: u64,
    /// Bumped whenever the actual proxy representation changes, not when a job is queued.
    pub revision: u64,
    worker: Option<Pending>,
    failed: bool,
    pub prepared: Option<Prepared>,
    pub status: TerrainSdfStatus,
    resident: Option<(u64, u64, wgpu::Buffer)>,
}
impl TerrainCache {
    pub fn update(
        &mut self,
        snapshot: &RenderSnapshot,
        key: u64,
        enabled: bool,
        deformed: &HashSet<MeshId>,
    ) {
        let new_world = self.scene != Some(snapshot.scene_serial);
        if new_world || self.scanned != Some((key, enabled)) {
            self.scene = Some(snapshot.scene_serial);
            let wanted = if enabled {
                sources(snapshot, deformed)
            } else {
                Vec::new()
            };
            self.scanned = Some((key, enabled));
            if (new_world && (enabled || !self.desired.is_empty())) || wanted != self.desired {
                self.dirty = if new_world {
                    None
                } else {
                    changed_footprints(&self.desired, &wanted)
                };
                self.proxy_failed = false;
                self.generation = self.generation.wrapping_add(1);
                self.resident = None;
                if self.prepared.take().is_some() {
                    self.revision = self.revision.wrapping_add(1);
                }
                self.failed = false;
                self.status = TerrainSdfStatus::default();
                self.desired = wanted;
            }
        }
        if let Some(job) = &self.worker {
            let result = match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("terrain worker disconnected".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let current = job.generation == self.generation;
                self.worker = None;
                if current {
                    match result {
                        Ok(prepared) => {
                            self.revision = self.revision.wrapping_add(1);
                            self.prepared = Some(prepared);
                            self.status.pending = false;
                        }
                        Err(reason) => self.reject(reason),
                    }
                }
            }
        }
        if self.desired.is_empty() {
            let label = if enabled {
                "no eligible terrain"
            } else {
                "disabled"
            };
            if self.status.reason.as_deref() != Some(label) || self.status.pending {
                self.status = TerrainSdfStatus {
                    reason: Some(label.into()),
                    ..Default::default()
                };
            }
            return;
        }
        if self.prepared.is_some() || self.failed {
            return;
        }
        self.status.pending = true;
        self.status.reason = None;
        // Bound background CPU/memory even if the user drags terrain every frame.
        if self.worker.is_some() {
            return;
        }
        let generation = self.generation;
        let src = self.desired.clone();
        let meshes = Arc::clone(&snapshot.meshes);
        let (tx, rx) = mpsc::sync_channel(1);
        let start = std::time::Instant::now();
        match std::thread::Builder::new()
            .name("terrain-sdf".into())
            .spawn(move || {
                let result = Prepared::bake(&meshes, &src);
                if let Ok(p) = &result {
                    log::info!(
                        "Terrain SDF: ready owners={} tiles={} bytes={} bake_ms={:.1}",
                        p.owners.len(),
                        p.field.tiles.len(),
                        p.field.words.len() * 16,
                        start.elapsed().as_secs_f64() * 1000.0
                    );
                }
                let _ = tx.send(result);
            }) {
            Ok(_) => self.worker = Some(Pending { generation, rx }),
            Err(err) => self.reject(err.to_string()),
        }
    }

    /// Extraction advances its serial even for an identical world/camera-only frame.
    /// Convert that journal to a geometry-change stamp; never rescan scene membership
    /// solely because the render frame advanced. Gaps/untrusted data are fail-closed.
    pub fn source_key(&mut self, snapshot: &RenderSnapshot, known_proxy_key: Option<u64>) -> u64 {
        let Some(changes) = snapshot.foliage.instance_changes(&snapshot.instances) else {
            self.journal = None;
            return known_proxy_key
                .unwrap_or_else(|| super::gi_proxy_key(snapshot))
                .rotate_left(1)
                & !1;
        };
        let serial = snapshot.scene_serial;
        let meshes = snapshot.meshes.gpu_change_sequence();
        let same_inputs = self.journal.is_some_and(|(scene, rev, assets)| {
            if scene != serial || assets != meshes {
                return false;
            }
            if rev == changes.revision {
                return true;
            }
            if rev.wrapping_add(1) != changes.revision {
                return false;
            }
            !changes.events.iter().any(|change| {
                use crate::snapshot::InstanceChange;
                (change.flags & (InstanceChange::CREATED | InstanceChange::REMOVED)) != 0
                    || self
                        .desired
                        .binary_search_by_key(&(change.index as u32), |s| s.instance)
                        .is_ok()
                    || snapshot
                        .instances
                        .get(change.index)
                        .and_then(|i| snapshot.meshes.try_asset(i.mesh))
                        .is_some_and(|a| terrain_name(&a.name))
            })
        });
        self.journal = Some((serial, changes.revision, meshes));
        if !same_inputs {
            self.journal_token = self.journal_token.wrapping_add(2);
        }
        self.journal_token | 1
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn dirty_bounds(&self) -> Option<&[Bounds]> {
        self.dirty.as_deref()
    }
    pub fn has_sources(&self) -> bool {
        !self.desired.is_empty()
    }

    pub fn request_proxy(&mut self, enabled: bool) {
        if self.proxy_requested != enabled {
            self.proxy_requested = enabled;
            self.proxy_failed = false;
            self.resident = None;
            self.status.ready = false;
        }
    }

    pub fn typed(&self) -> Option<&Prepared> {
        if self.proxy_requested && !self.proxy_failed {
            self.prepared.as_ref()
        } else {
            None
        }
    }

    pub fn resident_field(&self) -> Option<(&wgpu::Buffer, u32)> {
        let (revision, bytes, buffer) = self.resident.as_ref()?;
        (self.proxy_requested && self.status.ready && *revision == self.revision).then(|| {
            (
                buffer,
                u32::try_from(bytes / 16).expect("validated terrain offset"),
            )
        })
    }

    /// The ray arena can be too small even though the shared CPU field and the
    /// independent clipmap are valid. Do not poison another consumer's source.
    pub fn reject_proxy(&mut self, reason: String) {
        log::warn!("Terrain SDF: preserving proxy OBBs: {reason}");
        self.proxy_failed = true;
        self.resident = None;
        self.status = TerrainSdfStatus {
            reason: Some(reason),
            ..Default::default()
        };
    }

    pub fn reject(&mut self, reason: String) {
        log::warn!("Terrain SDF: keeping legacy OBBs: {reason}");
        self.prepared = None;
        self.resident = None;
        self.failed = true;
        self.status = TerrainSdfStatus {
            reason: Some(reason),
            ..Default::default()
        };
    }

    pub fn current_buffer(&self, buffer: &wgpu::Buffer) -> bool {
        self.resident
            .as_ref()
            .is_some_and(|(r, _, b)| *r == self.revision && b == buffer)
    }

    pub fn needs_payload(&self, buffer: &wgpu::Buffer, offset: u64) -> bool {
        self.resident
            .as_ref()
            .is_none_or(|(r, o, b)| *r != self.revision || *o != offset || b != buffer)
    }

    pub fn published(&mut self, buffer: &wgpu::Buffer, offset: u64) {
        self.resident = Some((self.revision, offset, buffer.clone()));
        let Some(p) = &self.prepared else {
            return;
        };
        if !self.status.ready {
            log::info!(
                "Terrain SDF: published owners={} replaced_obb={} tiles={} bytes={}",
                p.owners.len(),
                p.replaced_obbs,
                p.field.tiles.len(),
                p.field.words.len() * 16
            );
        }
        self.status = TerrainSdfStatus {
            ready: true,
            owners: p.owners.len() as u32,
            replaced_obbs: p.replaced_obbs,
            tiles: p.field.tiles.len() as u32,
            bytes: p.field.words.len() as u64 * 16,
            ..Default::default()
        };
    }
}

#[cfg(test)]
pub(super) fn prepare_for_test(s: &RenderSnapshot) -> Result<Prepared, String> {
    Prepared::bake(&s.meshes, &sources(s, &HashSet::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrain_sdf_selection_requires_a_whole_named_submesh() {
        for name in [
            "file:x#Terrain",
            "file:x#_Terrain",
            "file:ground.blend#_Terrain.004",
            "file:ground.blend#Terrain.999",
        ] {
            assert!(terrain_name(name), "{name}");
        }
        for name in [
            "Terrain",
            "file:Terrain/x#Water",
            "file:terrain.blend#Tree",
            "file:cliff#_Terrain.003-L01",
            "file:x#Terrain001",
            "file:x#Terrain.1",
            "file:x#NotTerrain.004",
            "file:#Terrain",
        ] {
            assert!(!terrain_name(name), "{name}");
        }
    }
}
