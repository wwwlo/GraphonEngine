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
use std::sync::{Arc, Weak};

use crate::{
    mesh::{MeshId, MeshLibrary},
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
}
