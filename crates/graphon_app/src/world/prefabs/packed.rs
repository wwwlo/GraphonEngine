//! Opt-in render packing; this never rewrites template nodes, picking IDs or transforms.
//! Existing renderer buckets already instance repeated MeshIds. Packing additionally
//! removes redundant section draws, but only when their complete shading and every
//! LOD's triangle coverage are equivalent to one whole-mesh draw.
use super::*;
use graphon_render::mesh::MeshAsset;
use std::collections::{HashMap, HashSet};

fn exact_partition(mesh: &MeshAsset) -> bool {
    let count = mesh.surface_count();
    count >= 2
        && (0..mesh.lod_count()).all(|lod| {
            let spans = if lod == 0 {
                &mesh.surfaces
            } else {
                &mesh.lods[lod - 1].surfaces
            };
            if spans.len() != count {
                return false;
            }
            let mut next = 0u32;
            for span in spans {
                if span.first_index != next || span.index_count == 0 || span.index_count % 3 != 0 {
                    return false;
                }
                let Some(end) = next.checked_add(span.index_count) else {
                    return false;
                };
                next = end;
            }
            next == mesh.lod_index_count(lod)
        })
}

fn source_is_static(t: &SceneData) -> bool {
    t.lights.is_empty()
        && t.cameras.is_empty()
        && t.decals.is_empty()
        && t.audio.is_empty()
        && t.particles.is_empty()
        && t.instances.is_empty()
        && t.post_volumes.is_empty()
        && t.probe_volumes.is_empty()
        && t.reflection_probes.is_empty()
        && t.fog_volumes.is_empty()
        && t.scatter_fields.is_empty()
        && t.deformables.is_empty()
        && t.sequence.is_none()
        && t.sequences.is_empty()
        && t.alife_authoring.is_none()
        && t.groups.iter().all(|g| {
            g.behavior_graph.is_empty()
                && g.script_params.is_empty()
                && g.canvas.is_none()
                && g.reflection_plane.is_none()
                && g.spline.is_none()
        })
        && t.objects.iter().all(|o| {
            o.behavior_graph.is_empty()
                && o.script_params.is_empty()
                && o.physics.is_none()
                && !o.nav_source
                && !o.ragdoll
                && o.animation.is_none()
                && o.animation_nla.is_none()
                && o.animation_machine.is_none()
                && o.skeleton.is_none()
                && o.gameplay.is_empty()
                && o.canvas.is_none()
                && o.interactable.is_none()
                && o.footsteps.is_none()
                && o.sound_surfaces.is_empty()
                && o.component_metadata.is_empty()
                && o.grass.is_none()
                && o.scatter.is_none()
                && !o.transparent
                && o.refl_probe_anchor.is_none()
                && o.material.shader.is_none()
                && o.material.tess.is_none()
                && o.surfaces
                    .iter()
                    .all(|s| s.material.shader.is_none() && s.material.tess.is_none())
        })
}

fn plain(m: MaterialSnapshot) -> bool {
    m.base_pass
        && m.shader == 0
        && !m.forward
        && !m.alpha_hashed
        && m.alpha_cutoff == 0.
        && m.fade_distance == 0.
        && m.transmission == 0.
        && m.tess.is_none()
        && m.planar_plane_id.is_none()
}

fn material_is_supported(world: &World, m: MaterialSnapshot, uid: u64) -> bool {
    if uid == 0 {
        return plain(m) && m.material_asset == 0;
    }
    // Fail closed on missing assets and all arbitrary multi-pass/SG materials.
    world.materials.get(&uid).is_some_and(|a| {
        a.passes.is_empty()
            && a.targets.is_empty()
            && a.shader.is_none()
            && a.keywords.is_empty()
            && a.sg_params.is_empty()
            && a.custom_params.is_empty()
    }) && world
        .resolve_material_asset(uid)
        .is_some_and(|a| !a.transparent && plain(a.snapshot()))
}

fn is_static(world: &World, o: &WorldObject) -> bool {
    let i = &o.instance;
    let mesh = world.meshes.asset(i.mesh);
    o.physics.is_none()
        && !o.nav_source
        && !o.ragdoll
        && o.behavior_graph.is_empty()
        && o.canvas.is_none()
        && o.script_params.is_empty()
        && o.gameplay.is_empty()
        && o.interactable.is_none()
        && o.footsteps.is_none()
        && o.sound_surfaces.is_empty()
        && o.component_metadata.is_empty()
        && o.scatter.is_none()
        && o.grass.is_none()
        && !world.deformable_scene.contains_key(&o.id)
        && mesh.skin.is_none()
        && mesh.morphs.is_none()
        && i.morph_weights.is_empty()
        && !i.transparent
        && i.transform.is_finite()
        && i.transform.determinant().abs() > 0.
        && i.surface_params.is_empty()
        && i.material_params.is_empty()
        && i.sg_params.is_empty()
        && i.reflection_probe_anchor == 0
        && material_is_supported(world, i.material, i.material_asset)
        && i.surface_mats.values().all(|s| {
            !s.transparent
                && s.sg_params.is_empty()
                && s.material_params.is_empty()
                && material_is_supported(world, s.material, s.material_asset)
        })
}

// The collapse uses section zero as representative, not the object's base
// material: all painted sections can legitimately share a different material.
fn homogeneous_sections(i: &MeshInstance, mesh: &MeshAsset) -> bool {
    if i.surface_mats.is_empty() || !exact_partition(mesh) {
        return false;
    }
    let count = mesh.surface_count() as u32;
    if i.surface_mats.keys().any(|&s| s >= count) {
        return false;
    }
    let state = |s| {
        i.surface_mats
            .get(&s)
            .map_or((i.material_asset, &i.material), |m| {
                (m.material_asset, &m.material)
            })
    };
    let (uid, inline) = state(0);
    (1..count).all(|s| {
        let (other_uid, other) = state(s);
        other_uid == uid && (uid != 0 || other == inline)
    })
}

/// Only ID-to-slot hints are cached. Every hit rechecks the ID, so a reorder,
/// delete/undo, additive load or recycled vector slot cannot select a sibling.
#[derive(Clone, Debug, Default)]
pub(crate) struct PackedSlots(HashMap<u64, PackedSlot>);
#[derive(Clone, Copy, Debug)]
enum PackedSlot {
    Object(usize),
    Group(usize),
}

impl PackedSlots {
    fn checked(&self, world: &World, id: u64) -> Option<PackedSlot> {
        match *self.0.get(&id)? {
            PackedSlot::Object(i) if world.instances.get(i)?.id == id => {
                Some(PackedSlot::Object(i))
            }
            PackedSlot::Group(i) if world.groups.get(i)?.id == id => Some(PackedSlot::Group(i)),
            _ => None,
        }
    }

    fn rebuild(&mut self, world: &World) {
        let wanted: HashSet<_> = world
            .prefab_instances
            .iter()
            .filter(|p| p.template.prefab_packed && p.patches.is_empty())
            .flat_map(|p| p.entity_ids.iter().copied())
            .collect();
        self.0.clear();
        self.0.extend(
            world
                .instances
                .iter()
                .enumerate()
                .filter(|(_, o)| wanted.contains(&o.id))
                .map(|(i, o)| (o.id, PackedSlot::Object(i))),
        );
        self.0.extend(
            world
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| wanted.contains(&g.id))
                .map(|(i, g)| (g.id, PackedSlot::Group(i))),
        );
    }
}

impl World {
    /// Membership is per authored placement. An unsafe sibling causes *the
    /// entire placement* to use its original linked path in the same frame.
    pub(crate) fn packed_prefab_sections(&self) -> HashSet<u64> {
        let mut result = HashSet::new();
        if !self
            .prefab_instances
            .iter()
            .any(|p| p.template.prefab_packed)
        {
            return result;
        }
        let mut slots = self.packed_slots.borrow_mut();
        let mut rebuilt = false;
        for p in &self.prefab_instances {
            if !p.template.prefab_packed || !p.patches.is_empty() || !source_is_static(&p.template)
            {
                continue;
            }
            let mut candidates = Vec::new();
            let valid = p.entity_ids.iter().all(|id| {
                let mut slot = slots.checked(self, *id);
                if slot.is_none() && !rebuilt {
                    slots.rebuild(self);
                    rebuilt = true;
                    slot = slots.checked(self, *id);
                }
                match slot {
                    Some(PackedSlot::Object(i)) => {
                        let o = &self.instances[i];
                        if !is_static(self, o) {
                            return false;
                        }
                        if homogeneous_sections(&o.instance, self.meshes.asset(o.instance.mesh)) {
                            candidates.push(*id);
                        }
                        true
                    }
                    Some(PackedSlot::Group(i)) => {
                        let g = &self.groups[i];
                        g.behavior_graph.is_empty()
                            && g.canvas.is_none()
                            && g.script_params.is_empty()
                            && g.reflection_plane.is_none()
                            && g.spline.is_none()
                    }
                    None => false,
                }
            });
            if valid {
                result.extend(candidates);
            }
        }
        result
    }
}
