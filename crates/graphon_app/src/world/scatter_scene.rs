//! Scene-owned authored scatter. Carriers are not scene geometry, physics bodies, or hierarchy nodes.
use super::*;

/// Immutable authoring frame; never attach it to the surface used by a stroke.
#[derive(Clone, Debug)]
pub(crate) struct WorldScatterField {
    pub owner: WorldObject,
    pub seed_id: u64,
}

/// Separate key range keeps brush/undo slots independent from object insert/remove.
/// Scene unload clears the editor history before slots can be reused.
pub(crate) const fn scatter_field_key(index: usize) -> usize {
    usize::MAX - index
}

impl World {
    pub fn scatter_carrier(&self, key: usize) -> Option<&WorldObject> {
        self.scene_scatter
            .get(scatter_field_key(key))
            .map(|f| &f.owner)
            .or_else(|| self.instances.get(key))
    }
    pub fn scatter_carrier_mut(&mut self, key: usize) -> Option<&mut WorldObject> {
        if let Some(f) = self.scene_scatter.get_mut(scatter_field_key(key)) {
            Some(&mut f.owner)
        } else {
            self.instances.get_mut(key)
        }
    }
    pub fn scatter_seed(&self, key: usize) -> u64 {
        self.scene_scatter
            .get(scatter_field_key(key))
            .map(|f| f.seed_id)
            .or_else(|| self.instances.get(key).map(|o| o.id))
            .unwrap_or_default()
    }
    pub fn scatter_sources(&self) -> impl Iterator<Item = (usize, &WorldObject)> {
        self.instances
            .iter()
            .enumerate()
            .filter(|(_, o)| o.grass.is_some() || o.scatter.is_some())
            .chain(
                self.scene_scatter
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (scatter_field_key(i), &f.owner)),
            )
    }
    pub(crate) fn new_scatter_field(&mut self) -> usize {
        let id = crate::scene::new_scene_id();
        let owner = WorldObject {
            id,
            name: "Расселение сцены".into(),
            parent: None,
            local: Mat4::IDENTITY,
            instance: MeshInstance {
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: Mat4::IDENTITY,
                prev_transform: Mat4::IDENTITY,
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                lod_override: None,
                sg_params: Default::default(),
                material_asset: 0,
                surface_mats: Default::default(),
                surface_params: Default::default(),
                material_params: Default::default(),
                morph_weights: vec![],
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },
            enabled: true,
            nav_source: false,
            physics: None,
            ragdoll: false,
            behavior_graph: vec![],
            script_params: Default::default(),
            tags: vec![],
            layer: 0,
            grass: None,
            scatter: None,
            canvas: None,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            component_metadata: Default::default(),
            gameplay: Default::default(),
        };
        let idx = self.scene_scatter.len();
        self.scene_scatter
            .push(WorldScatterField { owner, seed_id: id });
        scatter_field_key(idx)
    }

    /// Convert authored scene nodes after hierarchy composition and material resolution.
    /// Keep the exact basis and legacy seed; moving/deleting the old surface no longer matters.
    pub(crate) fn detach_legacy_scatter(&mut self, count: usize) {
        for surface in self.instances.iter_mut().take(count) {
            let grass = surface.grass.take();
            let scatter = surface.scatter.take();
            if grass.is_none() && scatter.is_none() {
                continue;
            }
            let mut owner = surface.clone();
            let seed_id = surface.id;
            owner.id = crate::scene::new_scene_id();
            owner.parent = None;
            owner.local = owner.instance.transform;
            owner.grass = grass;
            owner.scatter = scatter;
            owner.instance.mesh = graphon_render::mesh::MeshId::CUBE;
            owner.instance.surface_mats.clear();
            owner.instance.surface_params.clear();
            owner.instance.morph_weights.clear();
            owner.tags.clear();
            owner.script_params.clear();
            owner.behavior_graph.clear();
            owner.ragdoll = false;
            owner.physics = None;
            owner.nav_source = false;
            owner.canvas = None;
            owner.sound_surfaces = Default::default();
            owner.footsteps = None;
            owner.interactable = None;
            owner.gameplay.clear();
            self.scene_scatter
                .push(WorldScatterField { owner, seed_id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_field_survives_surface_deletion_and_roundtrip() {
        let mut scene = SceneData::demo();
        scene.objects[0].grass = Some(crate::scene::GesGrassField {
            points: vec![crate::scene::GesGrassPoint {
                pos: [1., 0., 2.],
                normal: [0., 1., 0.],
                scale: 0.75,
                variant: 0,
            }],
        });
        let old_id = scene.objects[0].id;
        scene.objects[0]
            .gameplay
            .entry("Pickup".into())
            .or_default();
        let mut world = World::from_scene(&scene);
        assert!(world.instances[0].grass.is_none(), "surface is not owner");
        assert!(world.instances[0].gameplay.contains_key("Pickup"));
        let field = &world.scene_scatter[0];
        assert!(field.owner.gameplay.is_empty());
        let basis = field.owner.instance.transform;
        assert_eq!(field.seed_id, old_id);
        assert_ne!(field.owner.id, old_id);
        world.instances.remove(0);
        let saved = SceneData::from_world(&world);
        assert_eq!(saved.scatter_fields.len(), 1);
        let loaded = World::from_scene(&saved);
        let new = &loaded.scene_scatter[0];
        assert_eq!(new.owner.instance.transform, basis);
        assert_eq!(new.seed_id, old_id);
        assert_eq!(
            new.owner.grass.as_ref().unwrap().points[0].pos,
            [1., 0., 2.]
        );
        assert!(!loaded.instances.iter().any(|o| o.id == new.owner.id));
    }
}
