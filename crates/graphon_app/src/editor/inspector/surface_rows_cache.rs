//! Mesh labels only. Scene object overrides and registry paths are read live.
use graphon_render::mesh::{MeshId, MeshLibrary};
use std::sync::Arc;

pub(super) struct SurfaceLabels {
    pub selected: String,
    pub plain: String,
    pub material_title: String,
}

#[derive(Default)]
pub(crate) struct SurfaceRowsCache {
    key: Option<(u64, u64, MeshId, u64)>,
    labels: Arc<[SurfaceLabels]>,
}

impl SurfaceRowsCache {
    pub(super) fn resolve(
        &mut self,
        scene: u64,
        object: u64,
        mesh: MeshId,
        meshes: &MeshLibrary,
    ) -> Arc<[SurfaceLabels]> {
        // A reimport can retain MeshId and surface count, but replace_full
        // changes its globally unique generation even for same-size data.
        let asset = meshes.asset(mesh);
        let key = Some((scene, object, mesh, asset.generation));
        if self.key != key {
            self.labels = (0..asset.surface_count())
                .map(|i| {
                    let name = asset
                        .surfaces
                        .get(i)
                        .map(|s| std::borrow::Cow::Borrowed(s.name.as_str()))
                        .unwrap_or_else(|| format!("surface_{i}").into());
                    SurfaceLabels {
                        selected: format!("▶ {name}"),
                        plain: format!("   {name}"),
                        material_title: format!("Материал — поверхность «{name}»"),
                    }
                })
                .collect();
            self.key = key;
        }
        Arc::clone(&self.labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::mesh::{cube, MeshSurface};
    #[test]
    fn same_id_and_count_reimport_replaces_labels() {
        let mut meshes = MeshLibrary::procedural();
        let mut cache = SurfaceRowsCache::default();
        let id = MeshId(1);
        let initial = cache.resolve(1, 1, id, &meshes);
        assert!(Arc::ptr_eq(&initial, &cache.resolve(1, 1, id, &meshes)));
        let cpu = cube();
        let span = MeshSurface {
            name: "After".into(),
            first_index: 0,
            index_count: cpu.indices.len() as u32,
        };
        assert!(meshes.replace_full(id, cpu, None, None, None, vec![span], vec![], vec![]));
        let updated = cache.resolve(1, 1, id, &meshes);
        assert!(!Arc::ptr_eq(&updated, &initial));
        assert_eq!(updated.len(), initial.len());
        assert_eq!(updated[0].plain, "   After");
        assert!(!Arc::ptr_eq(&updated, &cache.resolve(2, 1, id, &meshes)));
    }
}
