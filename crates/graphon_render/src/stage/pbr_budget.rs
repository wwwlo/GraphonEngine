//! A sided stock draw must never steal a required SG camera/shadow draw slot.
//! Budget at structural changes, before Object upload. Visibility/motion can only
//! reduce the bound; mirrored and degenerate matrices are already budgeted.
use crate::resources::{CULL_LOD_MAX, GRAPH_SLOT_ENTRIES};
#[cfg(test)]
use crate::resources::{MAX_GRAPH_DRAWS, MAX_SHADOW_GRAPH_DRAWS};
use crate::{
    mesh::MeshLibrary,
    procedural_scatter::ScatterScene,
    snapshot::{InstanceChange as Change, RenderSnapshot},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct SidedBudget {
    pub disabled: bool,
    serial: u64,
    revision: u64,
    meshes: Weak<MeshLibrary>,
    scatter: Option<Weak<ScatterScene>>,
    cpu: (usize, usize),
    tiles: (usize, usize),
    pub has_sided: bool,
}

fn bounded_chunks(n: usize, lods: usize, parity_groups: usize, isolated: bool) -> usize {
    if n == 0 {
        return 0;
    }
    // CPU-selected LOD splits between levels; GPU-selected LOD may duplicate a
    // complete group per level. Up to parity_groups independently rounded
    // subgroups (positive/negative/singular) exist in each level.
    let per_level = if isolated {
        n
    } else {
        n.min(n.div_ceil(GRAPH_SLOT_ENTRIES as usize) + parity_groups - 1)
    };
    per_level.saturating_mul(lods)
}

fn over_budget(cpu: (usize, usize), tiles: (usize, usize), limit: (usize, usize)) -> bool {
    cpu.0.saturating_add(tiles.0) > limit.0 || cpu.1.saturating_add(tiles.1) > limit.1
}

impl SidedBudget {
    pub(super) fn procedural_slots(&self) -> (usize, usize) {
        self.tiles
    }

    pub fn update(&mut self, snapshot: &RenderSnapshot, limit: (usize, usize)) {
        let changes = snapshot.foliage.instance_changes(&snapshot.instances);
        let mesh_key = Arc::downgrade(&snapshot.meshes);
        let rebuild = !self.meshes.ptr_eq(&mesh_key)
            || self.serial != snapshot.scene_serial
            || changes.is_none_or(|b| {
                b.revision == 0
                    || (b.revision != self.revision
                        && (b.revision != self.revision.wrapping_add(1)
                            || b.events.iter().any(|e| {
                                e.flags
                                    & (Change::CREATED
                                        | Change::REMOVED
                                        | Change::MESH
                                        | Change::MATERIAL
                                        | Change::VISIBILITY)
                                    != 0
                            })))
            });
        if rebuild {
            self.serial = snapshot.scene_serial;
            self.meshes = mesh_key;
            self.cpu = (0, 0);
            self.has_sided = snapshot
                .instances
                .iter()
                .any(|i| i.uses_sided_pbr() && i.material.base_pass);
            if self.has_sided {
                // Classify without relying on currently compiled SG variants (unknown
                // graphs only overestimate). No dynamic visibility or transform in key.
                let mut groups = BTreeMap::new();
                for i in snapshot.instances.iter() {
                    let m = &i.material;
                    let sided = i.uses_sided_pbr();
                    if !m.base_pass || !(m.shader != 0 || i.sectioned || i.transparent || sided) {
                        continue;
                    }
                    let cull = if sided {
                        match m.cull {
                            crate::shader_graph::SgCull::Back => 1,
                            crate::shader_graph::SgCull::Front => 2,
                            crate::shader_graph::SgCull::Off => 0,
                        }
                    } else {
                        0
                    };
                    let params = if m.shader != 0 {
                        m.sg_params_key
                    } else if sided {
                        0
                    } else {
                        super::pbr_bucket_key(m)
                    };
                    let section = if sided && !i.sectioned {
                        crate::resources::WHOLE_MESH_SECTION
                    } else {
                        i.section
                    };
                    let key = (
                        i.mesh.0,
                        section,
                        m.shader,
                        m.sg_statics_key,
                        params,
                        i.transparent,
                        m.forward,
                        cull,
                        sided && !i.sectioned,
                    );
                    let counts = groups.entry(key).or_insert((0usize, 0usize));
                    counts.0 += 1;
                    counts.1 += usize::from(i.cast_shadows && (sided || m.shader != 0));
                }
                for ((mesh, _, _, _, _, glass, _, cull, _), (camera, shadow)) in groups {
                    let lods = snapshot
                        .meshes
                        .asset(crate::mesh::MeshId(mesh))
                        .lod_count()
                        .clamp(1, CULL_LOD_MAX as usize);
                    let splits = if cull == 0 { 1 } else { 3 };
                    self.cpu.0 = self
                        .cpu
                        .0
                        .saturating_add(bounded_chunks(camera, lods, splits, glass));
                    self.cpu.1 = self
                        .cpu
                        .1
                        .saturating_add(bounded_chunks(shadow, lods, splits, false));
                }
            }
        }
        self.revision = changes.map_or(0, |batch| batch.revision);
        let scatter = snapshot.foliage.scatter_revision(&snapshot.instances);
        let same = match (&self.scatter, &scatter) {
            (Some(a), Some(b)) => a.ptr_eq(b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.tiles = (0, 0);
            if let Some(scene) = crate::procedural_scatter::attached_scene(snapshot) {
                for tile in &scene.tiles {
                    let Some(v) = scene.variants.get(tile.slots[2] as usize) else {
                        continue;
                    };
                    if v.indices[2] == 0 && v.indices[3] == 0 {
                        continue;
                    }
                    let n = (tile.slots[1] as usize).div_ceil(GRAPH_SLOT_ENTRIES as usize);
                    self.tiles.0 = self.tiles.0.saturating_add(n);
                    if scene
                        .templates
                        .get(v.indices[0] as usize)
                        .is_some_and(|t| t[59] > 0.5)
                    {
                        self.tiles.1 = self.tiles.1.saturating_add(n);
                    }
                }
            }
            self.scatter = scatter;
        }
        let disable = self.has_sided && over_budget(self.cpu, self.tiles, limit);
        if disable && !self.disabled {
            log::warn!("Stock PBR face culling disabled: CPU draw slot upper bound {:?} plus procedural reservations {:?}; preserving geometry with two-sided pipelines", self.cpu,self.tiles);
        }
        self.disabled = disable;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_boundary_includes_procedural_reservations_and_separate_shadow_cap() {
        assert!(!over_budget(
            (MAX_GRAPH_DRAWS - 2, MAX_SHADOW_GRAPH_DRAWS - 3),
            (2, 3),
            (MAX_GRAPH_DRAWS, MAX_SHADOW_GRAPH_DRAWS)
        ));
        assert!(over_budget(
            (MAX_GRAPH_DRAWS - 1, 0),
            (2, 0),
            (MAX_GRAPH_DRAWS, MAX_SHADOW_GRAPH_DRAWS)
        ));
        assert!(over_budget(
            (0, MAX_SHADOW_GRAPH_DRAWS - 1),
            (0, 2),
            (MAX_GRAPH_DRAWS, MAX_SHADOW_GRAPH_DRAWS)
        ));
    }
    #[test]
    fn conservative_budget_covers_fragmented_signs_lod_and_individually_sorted_glass() {
        for a in [0usize, 1, 255, 256, 257, 1025] {
            for b in [0usize, 1, 255, 256, 257] {
                for c in [0usize, 1, 256] {
                    let real = [a, b, c]
                        .into_iter()
                        .map(|n| n.div_ceil(256))
                        .sum::<usize>();
                    assert!(bounded_chunks(a + b + c, 4, 3, false) >= 4 * real);
                    assert_eq!(bounded_chunks(a + b + c, 4, 1, true), 4 * (a + b + c));
                }
            }
        }
    }
}
