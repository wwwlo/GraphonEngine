//! Coherency layer for the persistent GPU mesh and texture registries.
//!
//! The actual GPU records stay in FrameResources (mesh IDs, shared geometry
//! allocations, texture-array layer IDs and their bind groups). Keeping a
//! second copy here would introduce stale GPU handles. Instead, the identity
//! of the immutable asset libraries tells the renderer whether their existing
//! registries need synchronisation at all.
//!
//! World edits use Arc::make_mut. Holding a Weak reference also makes an
//! in-place make_mut detach from an observed allocation, even after the last
//! strong reference to an old snapshot has been dropped. Therefore an asset
//! change cannot be mistaken for an unchanged frame.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

use crate::{
    mesh::{MeshId, MeshLibrary},
    snapshot::{MaterialPipelineSnapshot, RenderSnapshot, SgFrameGraph},
    textures::TextureLibrary,
};

pub(super) enum MeshAssetWork {
    Unchanged,
    Full,
    Dirty(Vec<MeshId>),
}

pub(super) enum TextureAssetWork {
    Unchanged,
    Full,
    Dirty { color: Vec<usize>, data: Vec<usize> },
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AssociationWork {
    pub changed: bool,
    pub shader_updates: u32,
    pub material_updates: u32,
    pub pipeline_resolves: u32,
}

/// Persistent CPU-side render associations. The GPU resources themselves stay
/// in FrameResources; this cache only keeps stable numeric lookup tables and
/// conservative eligibility metadata that used to be reconstructed every frame.
#[derive(Default)]
pub(crate) struct SceneAssetAssociations {
    pub(crate) revision: u64,
    pub(crate) static_graphs: HashSet<(u64, u64)>,
    pub(crate) safe_graphs: HashSet<(u64, u64)>,
    pub(crate) geometry_pass_materials: HashSet<u64>,
    pub(crate) material_pipeline_of: HashMap<u64, usize>,
    pub(crate) material_pass_visibility: HashMap<u64, (bool, bool)>,
    pub(crate) material_variant_keys: Vec<Vec<Option<(u64, u64, u64, u64, u64)>>>,
    graph_records: HashMap<(u64, u64), u64>,
    material_records: HashMap<u64, u64>,
}

#[derive(Default)]
pub(crate) struct SceneAssetDatabase {
    meshes: Weak<MeshLibrary>,
    mesh_revision: u64,
    mesh_count: usize,
    color_textures: Weak<TextureLibrary>,
    data_textures: Weak<TextureLibrary>,
    color_revision: u64,
    data_revision: u64,
    color_count: usize,
    data_count: usize,
    texture_initialized: bool,
    association_signature: u64,
    association_shader_revision: u64,
    association_material_revision: u64,
    association_instance_revision: u64,
    association_scene_serial: u64,
    associations: Arc<SceneAssetAssociations>,
}

impl SceneAssetDatabase {
    /// O(1) on an unchanged frame, independent of camera/transform revisions.
    /// A COW reimport replays only the mesh IDs recorded after our revision.
    pub(super) fn mesh_work(&mut self, current: &Arc<MeshLibrary>) -> MeshAssetWork {
        if std::ptr::eq(self.meshes.as_ptr(), Arc::as_ptr(current)) {
            return MeshAssetWork::Unchanged;
        }
        let incremental = if self.mesh_revision != 0 && current.len() >= self.mesh_count {
            current.gpu_changes_since(self.mesh_revision).map(|events| {
                let mut ids: Vec<MeshId> = events.iter().map(|(_, id)| *id).collect();
                ids.sort_unstable_by_key(|id| id.0);
                ids.dedup_by_key(|id| id.0);
                ids
            })
        } else {
            None
        };
        self.meshes = Arc::downgrade(current);
        self.mesh_revision = current.gpu_change_sequence();
        self.mesh_count = current.len();
        match incremental {
            Some(ids) if ids.is_empty() => MeshAssetWork::Unchanged,
            Some(ids) => MeshAssetWork::Dirty(ids),
            None => MeshAssetWork::Full,
        }
    }

    /// Texture descriptor array indices are stable: a reimport uploads only
    /// dirty layers. Capacity/scene changes take the full bind-group path.
    pub(super) fn texture_work(
        &mut self,
        colors: &Arc<TextureLibrary>,
        data: &Arc<TextureLibrary>,
    ) -> TextureAssetWork {
        let first = !self.texture_initialized;
        self.texture_initialized = true;
        let same_color = std::ptr::eq(self.color_textures.as_ptr(), Arc::as_ptr(colors));
        let same_data = std::ptr::eq(self.data_textures.as_ptr(), Arc::as_ptr(data));
        if same_color && same_data {
            return TextureAssetWork::Unchanged;
        }
        let color = if same_color {
            Some(Vec::new())
        } else if self.color_count == 0 && colors.is_empty() {
            Some(Vec::new())
        } else if self.color_revision != 0 && self.color_count == colors.len() {
            colors.gpu_changes_since(self.color_revision).map(|events| {
                let mut ids: Vec<usize> = events.iter().map(|(_, id)| *id).collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            })
        } else {
            None
        };
        let data_dirty = if same_data {
            Some(Vec::new())
        } else if self.data_count == 0 && data.is_empty() {
            Some(Vec::new())
        } else if self.data_revision != 0 && self.data_count == data.len() {
            data.gpu_changes_since(self.data_revision).map(|events| {
                let mut ids: Vec<usize> = events.iter().map(|(_, id)| *id).collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            })
        } else {
            None
        };
        self.color_textures = Arc::downgrade(colors);
        self.data_textures = Arc::downgrade(data);
        self.color_revision = colors.gpu_change_sequence();
        self.data_revision = data.gpu_change_sequence();
        self.color_count = colors.len();
        self.data_count = data.len();
        match (color, data_dirty) {
            _ if first => TextureAssetWork::Full,
            (Some(color), Some(data)) if color.is_empty() && data.is_empty() => {
                TextureAssetWork::Unchanged
            }
            (Some(color), Some(data)) => TextureAssetWork::Dirty { color, data },
            _ => TextureAssetWork::Full,
        }
    }

    /// Resolve material/shader associations only after render-relevant content
    /// changes. Extracted snapshots carry a monotonic instance journal plus
    /// shader/material revisions, so a normal static or transform-only frame is
    /// O(number of dirty instances), not O(number of scene assets). The full
    /// signature is retained only as a conservative fallback after a journal
    /// gap, a scene switch, or a content revision.
    pub(super) fn sync_render_associations(
        &mut self,
        snapshot: &RenderSnapshot,
    ) -> AssociationWork {
        // Mesh replacement only changes persistent geometry/bounds IDs.
        // It cannot change the material/shader association tables.
        const ASSOCIATION_INSTANCE_FLAGS: u8 = crate::snapshot::InstanceChange::CREATED
            | crate::snapshot::InstanceChange::REMOVED
            | crate::snapshot::InstanceChange::MATERIAL
            | crate::snapshot::InstanceChange::VISIBILITY;

        let changes = snapshot.foliage.instance_changes(&snapshot.instances);
        let journal_contiguous = changes.is_some_and(|batch| {
            self.association_instance_revision != 0
                && batch.revision == self.association_instance_revision.wrapping_add(1)
        });
        let relevant_instance_change = changes.is_none_or(|batch| {
            !journal_contiguous
                || batch
                    .events
                    .iter()
                    .any(|event| event.flags & ASSOCIATION_INSTANCE_FLAGS != 0)
        });
        let revisions_match = self.association_shader_revision
            == snapshot.scene_asset_shader_revision
            && self.association_material_revision == snapshot.scene_asset_material_revision;
        let scene_matches = self.association_scene_serial == snapshot.scene_serial;

        if self.associations.revision != 0
            && revisions_match
            && scene_matches
            && !relevant_instance_change
        {
            if let Some(batch) = changes {
                self.association_instance_revision = batch.revision;
            }
            return AssociationWork::default();
        }

        // Slow path only: validate whether a relevant edit actually changed the
        // association tables. A material scalar edit, for example, updates the
        // persistent instance/material record but need not rebuild pipeline maps.
        let signature =
            render_association_signature(&snapshot.surface_graphs, &snapshot.material_pipelines);
        if self.associations.revision != 0
            && signature == self.association_signature
            && scene_matches
        {
            self.association_shader_revision = snapshot.scene_asset_shader_revision;
            self.association_material_revision = snapshot.scene_asset_material_revision;
            if let Some(batch) = changes {
                self.association_instance_revision = batch.revision;
            }
            return AssociationWork::default();
        }

        let mut next =
            build_render_associations(&snapshot.surface_graphs, &snapshot.material_pipelines);
        next.revision = self.associations.revision.wrapping_add(1).max(1);
        let shader_updates =
            changed_record_count(&self.associations.graph_records, &next.graph_records);
        let material_updates =
            changed_record_count(&self.associations.material_records, &next.material_records);
        self.association_signature = signature;
        self.association_shader_revision = snapshot.scene_asset_shader_revision;
        self.association_material_revision = snapshot.scene_asset_material_revision;
        self.association_scene_serial = snapshot.scene_serial;
        self.association_instance_revision = changes.map_or(0, |batch| batch.revision);
        self.associations = Arc::new(next);
        AssociationWork {
            changed: true,
            shader_updates,
            material_updates,
            pipeline_resolves: shader_updates.saturating_add(material_updates),
        }
    }

    pub(super) fn resolved_associations(&self) -> Arc<SceneAssetAssociations> {
        Arc::clone(&self.associations)
    }

    /// Number of persistent render-ready records represented by this coherency
    /// layer. This diagnostic is O(1) and never scans asset payloads.
    pub(super) fn record_count(&self) -> u32 {
        let total = self
            .mesh_count
            .saturating_add(self.color_count)
            .saturating_add(self.data_count)
            .saturating_add(self.associations.graph_records.len())
            .saturating_add(self.associations.material_records.len());
        u32::try_from(total).unwrap_or(u32::MAX)
    }

    /// Off-screen mesh preview can temporarily replace entries in the shared
    /// GPU mesh registry with a different library. Revalidate next frame.
    pub(super) fn invalidate_meshes_if_different(&mut self, preview: &MeshLibrary) {
        if !std::ptr::eq(self.meshes.as_ptr(), preview) {
            self.meshes = Weak::new();
            self.mesh_revision = 0;
            self.mesh_count = 0;
        }
    }
}

fn mix_hash(hash: u64, value: u64) -> u64 {
    (hash.rotate_left(7) ^ value.wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_mul(0x1000_0000_01B3)
}

fn graph_static_key(graph: &SgFrameGraph) -> u64 {
    if graph.code.is_some() {
        0
    } else {
        crate::shader_graph::ShaderGraph::static_hash_of(&graph.statics)
    }
}

fn fnv1a_join_after(parts: &[String]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (index, part) in parts.iter().enumerate() {
        if index != 0 {
            hash ^= 0x1f;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for &byte in part.as_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn material_record_hash(pipeline: &MaterialPipelineSnapshot) -> u64 {
    let mut hash = mix_hash(0xA55E_7DBA_51D0_0001, pipeline.uid);
    hash = mix_hash(hash, u64::from(pipeline.base_pass));
    hash = mix_hash(hash, pipeline.passes.len() as u64);
    for pass in &pipeline.passes {
        hash = mix_hash(hash, pass.order as u64);
        hash = mix_hash(hash, pass.shader);
        hash = mix_hash(hash, pass.identity_hash);
        hash = mix_hash(hash, pass.params_key);
        hash = mix_hash(hash, pass.statics_key);
        hash = mix_hash(hash, pass.layout.hash());
        hash = mix_hash(hash, crate::hash::fnv1a(pass.name.as_bytes()));
        hash = mix_hash(hash, fnv1a_join_after(&pass.after));
        hash = mix_hash(hash, u64::from(pass.error.is_some()));
    }
    hash
}

fn render_association_signature(
    graphs: &[SgFrameGraph],
    pipelines: &[MaterialPipelineSnapshot],
) -> u64 {
    let mut hash = mix_hash(0x5C3E_0A55_E700_0001, graphs.len() as u64);
    for graph in graphs {
        hash = mix_hash(hash, graph.uid);
        hash = mix_hash(hash, graph.identity_hash);
        hash = mix_hash(hash, graph.params_key);
        hash = mix_hash(hash, u64::from(graph.code.is_some()));
    }
    hash = mix_hash(hash, pipelines.len() as u64);
    for pipeline in pipelines {
        hash = mix_hash(hash, material_record_hash(pipeline));
    }
    hash
}

fn build_render_associations(
    graphs: &[SgFrameGraph],
    pipelines: &[MaterialPipelineSnapshot],
) -> SceneAssetAssociations {
    let mut out = SceneAssetAssociations::default();
    let mut graph_by_identity = HashMap::with_capacity(graphs.len());
    for graph in graphs {
        let static_key = graph_static_key(graph);
        out.graph_records
            .insert((graph.uid, static_key), graph.identity_hash);
        graph_by_identity.insert((graph.uid, graph.identity_hash), graph);
        if graph.code.is_none() && !graph.graph.has_vertex_deformation() {
            out.static_graphs.insert((graph.uid, static_key));
            let kind_is_safe = matches!(
                graph.graph.kind,
                crate::shader_graph::SgKind::Surface | crate::shader_graph::SgKind::Glass
            ) || (graph.graph.kind == crate::shader_graph::SgKind::Free
                && crate::shader_graph_universal::is_free_surface(&graph.graph));
            if kind_is_safe {
                out.safe_graphs.insert((graph.uid, static_key));
            }
        }
    }

    for (index, pipeline) in pipelines.iter().enumerate() {
        out.material_pipeline_of.insert(pipeline.uid, index);
        out.material_records
            .insert(pipeline.uid, material_record_hash(pipeline));
        out.material_variant_keys.push(
            pipeline
                .passes
                .iter()
                .map(|pass| {
                    if pass.error.is_some() || pass.shader == 0 {
                        return None;
                    }
                    let entry = graph_by_identity.get(&(pass.shader, pass.identity_hash))?;
                    Some((
                        pass.shader,
                        pass.statics_key,
                        pass.layout.hash(),
                        entry.identity_hash ^ crate::hash::fnv1a(pass.name.as_bytes()),
                        pipeline.uid ^ fnv1a_join_after(&pass.after),
                    ))
                })
                .collect(),
        );
        let mut has_geometry = false;
        let mut safe_geometry = true;
        for pass in pipeline
            .passes
            .iter()
            .filter(|pass| pass.error.is_none())
            .filter(|pass| pass.layout.execution == crate::material_pass::PassExecution::Geometry)
        {
            has_geometry = true;
            let safe = graph_by_identity
                .get(&(pass.shader, pass.identity_hash))
                .is_some_and(|entry| entry.code.is_none() && !entry.graph.has_vertex_deformation());
            safe_geometry &= safe;
        }
        if has_geometry {
            out.geometry_pass_materials.insert(pipeline.uid);
        }
        out.material_pass_visibility
            .insert(pipeline.uid, (has_geometry, safe_geometry));
    }
    out
}

fn changed_record_count<K: Eq + std::hash::Hash, V: PartialEq>(
    previous: &HashMap<K, V>,
    current: &HashMap<K, V>,
) -> u32 {
    let changed = current
        .iter()
        .filter(|(key, value)| previous.get(*key) != Some(*value))
        .count();
    let removed = previous
        .keys()
        .filter(|key| !current.contains_key(*key))
        .count();
    u32::try_from(changed.saturating_add(removed)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_libraries_have_no_asset_work() {
        let meshes = Arc::new(MeshLibrary::default());
        let color = Arc::new(TextureLibrary::default());
        let data = Arc::new(TextureLibrary::default());
        let mut db = SceneAssetDatabase::default();
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Full));
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Full
        ));
        for _ in 0..8 {
            assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Unchanged));
            assert!(matches!(
                db.texture_work(&color, &data),
                TextureAssetWork::Unchanged
            ));
        }
    }

    #[test]
    fn edit_and_reimport_invalidate_only_affected_library() {
        let mut meshes = Arc::new(MeshLibrary::procedural());
        let mut color = Arc::new(TextureLibrary::default());
        let data = Arc::new(TextureLibrary::default());
        let mut db = SceneAssetDatabase::default();
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Full));
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Full
        ));

        // A no-op COW detaches the pointer, but must not upload GPU records.
        let _ = Arc::make_mut(&mut meshes);
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Unchanged));
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Unchanged
        ));

        // Real reimport writes one journal event and updates only one mesh.
        let cpu = meshes.asset(MeshId::CUBE).cpu.clone();
        assert!(Arc::make_mut(&mut meshes).replace(MeshId::CUBE, cpu, None));
        match db.mesh_work(&meshes) {
            MeshAssetWork::Dirty(ids) => assert_eq!(ids, vec![MeshId::CUBE]),
            _ => panic!("a single reimport must not rebuild all mesh records"),
        }
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Unchanged));

        let _ = Arc::make_mut(&mut color);
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Unchanged
        ));
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Unchanged
        ));
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Unchanged));

        // Previewing the same library keeps the scene GPU cache valid.
        db.invalidate_meshes_if_different(&meshes);
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Unchanged));
        let preview = MeshLibrary::default();
        db.invalidate_meshes_if_different(&preview);
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Full));
    }

    #[test]
    fn one_texture_reimport_only_updates_its_layer() {
        let mut color = Arc::new(TextureLibrary::with_white_layer());
        let data = Arc::new(TextureLibrary::with_white_layer());
        let mut db = SceneAssetDatabase::default();
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Full
        ));
        let layer = Arc::make_mut(&mut color).push("test".into(), &[255, 0, 0, 255], 1, 1);
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Full
        ));
        assert!(Arc::make_mut(&mut color).replace_layer(layer as usize, &[0, 255, 0, 255], 1, 1,));
        match db.texture_work(&color, &data) {
            TextureAssetWork::Dirty { color, data } => {
                assert_eq!(color, vec![layer as usize]);
                assert!(data.is_empty());
            }
            _ => panic!("a texture replacement must upload only one layer"),
        }
        assert!(matches!(
            db.texture_work(&color, &data),
            TextureAssetWork::Unchanged
        ));
    }

    #[test]
    fn dropping_a_library_does_not_reuse_stale_identity() {
        let mut db = SceneAssetDatabase::default();
        let meshes = Arc::new(MeshLibrary::default());
        assert!(matches!(db.mesh_work(&meshes), MeshAssetWork::Full));
        drop(meshes);
        let replacement = Arc::new(MeshLibrary::default());
        assert!(matches!(db.mesh_work(&replacement), MeshAssetWork::Full));
    }

    #[test]
    fn allocation_free_after_hash_matches_joined_key() {
        let parts = vec![
            "depth".to_owned(),
            "forward".to_owned(),
            "shadow".to_owned(),
        ];
        assert_eq!(
            fnv1a_join_after(&parts),
            crate::hash::fnv1a(parts.join("\u{1f}").as_bytes())
        );
        assert_eq!(fnv1a_join_after(&[]), crate::hash::fnv1a(b""));
    }

    #[test]
    fn changed_record_count_is_fine_grained() {
        let previous = HashMap::from([(1u64, 10u64), (2, 20), (3, 30)]);
        let same = previous.clone();
        assert_eq!(changed_record_count(&previous, &same), 0);

        let mut one_changed = previous.clone();
        one_changed.insert(2, 21);
        assert_eq!(changed_record_count(&previous, &one_changed), 1);

        let mut removed_and_changed = one_changed;
        removed_and_changed.remove(&3);
        assert_eq!(changed_record_count(&previous, &removed_and_changed), 2);
    }

    #[test]
    fn material_assignment_and_removal_invalidate_only_affected_record() {
        let material = MaterialPipelineSnapshot {
            uid: 42,
            base_pass: true,
            passes: Vec::new(),
        };
        let initial = build_render_associations(&[], &[material.clone()]);
        let initial_signature = render_association_signature(&[], &[material.clone()]);

        let mut edited = material.clone();
        edited.base_pass = false;
        let updated = build_render_associations(&[], &[edited.clone()]);
        assert_ne!(
            initial_signature,
            render_association_signature(&[], &[edited])
        );
        assert_eq!(
            changed_record_count(&initial.material_records, &updated.material_records),
            1
        );
        assert_eq!(initial.material_pipeline_of.get(&42), Some(&0));

        let empty = build_render_associations(&[], &[]);
        assert_eq!(
            changed_record_count(&updated.material_records, &empty.material_records),
            1
        );
        assert!(empty.material_pipeline_of.get(&42).is_none());
    }
}
