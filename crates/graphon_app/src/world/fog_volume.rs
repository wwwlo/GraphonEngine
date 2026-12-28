//! Локальные туманные объёмы: сферы с цветным инскаттером внутри
//! глобального froxel-тумана (эмиссивное свечение, от света не зависит).
//! Нода иерархии — лист (как пост-вольюмы): центр = композированный
//! transform.pos, радиус — собственное поле (масштаб трансформа не
//! используется).

use super::*;

/// Туманный объём мира (лист иерархии): сфера с радиусом/цветом/плотностью.
#[derive(Clone, PartialEq, Debug)]
pub struct FogVolumeNode {
    pub medium: crate::scene::FogMediumSettings,
    /// Immutable validated payload, shared across snapshots and never serialized in the scene.
    pub field: Option<graphon_render::snapshot::FogFieldSnapshot>,
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень (лист
    /// иерархии, родителем волюм быть не может).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают extract/гизмо.
    pub transform: Mat4,
    /// Радиус сферы (м).
    pub radius: f32,
    /// Форма bounded Shader Graph Volume. Legacy froxel всегда Sphere.
    pub shape: graphon_render::snapshot::VolumeShape,
    /// Полуразмеры ориентированного Box bounds, м.
    pub half_extents: Vec3,
    /// Цвет инскаттера (линейный, альбедо тумана).
    pub tint: [f32; 3],
    /// Пиковая плотность в центре (1/м).
    pub density: f32,
    /// 0 = legacy froxel-volume; иначе UID Volume-графа.
    pub shader: u64,
    pub shader_rel: Option<String>,
    /// PNG-атлас row-major Z-срезов плотности.
    pub texture: Option<String>,
    pub atlas: [u32; 2],
    pub steps: u32,
    /// Number of bounded Beer-Lambert self-shadow samples (0 disables it).
    pub shadow_steps: u32,
    /// Maximum distance in metres for secondary self-shadow integration.
    pub shadow_distance: f32,
}

impl Default for FogVolumeNode {
    fn default() -> Self {
        Self {
            medium: Default::default(),
            field: None,
            id: 0,
            name: String::new(),
            tags: Vec::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            radius: 2.0,
            shape: graphon_render::snapshot::VolumeShape::Sphere,
            half_extents: Vec3::splat(2.0),
            tint: [1.0, 1.0, 1.0],
            density: 0.1,
            shader: 0,
            shader_rel: None,
            texture: None,
            atlas: [8, 8],
            steps: 48,
            shadow_steps: 0,
            shadow_distance: 8.0,
        }
    }
}

impl FogVolumeNode {
    pub fn uses_graph(&self) -> bool {
        matches!(
            self.medium.mode,
            crate::scene::FogMediumMode::Legacy | crate::scene::FogMediumMode::ShaderGraph
        )
    }

    pub fn emits_sphere(&self) -> bool {
        use crate::scene::FogMediumMode;
        self.medium.mode == FogMediumMode::Sphere
            || (self.medium.mode == FogMediumMode::Legacy && self.shader == 0)
    }

    pub fn medium_snapshot(&self) -> Option<graphon_render::snapshot::FogMediumSnapshot> {
        use crate::scene::FogMediumMode;
        let field = match self.medium.mode {
            FogMediumMode::Legacy | FogMediumMode::Sphere | FogMediumMode::ShaderGraph => {
                return None
            }
            FogMediumMode::Box => None,
            FogMediumMode::BakedVolume => {
                let f = self.field.as_ref()?;
                if f.uid == 0
                    || f.uid != self.medium.bake.baked_uid
                    || f.revision == 0
                    || f.revision != self.medium.bake.baked_fingerprint
                {
                    return None;
                }
                Some(f.clone())
            }
        };
        if !self.half_extents.is_finite() || self.half_extents.min_element() <= 0.0 {
            return None;
        }
        let uvw_basis = self.transform * Mat4::from_scale(self.half_extents * 2.0);
        let determinant = uvw_basis.determinant();
        if !determinant.is_finite() || determinant == 0.0 {
            return None;
        }
        let world_to_uvw = Mat4::from_translation(Vec3::splat(0.5)) * uvw_basis.inverse();
        if !world_to_uvw.is_finite() {
            return None;
        }
        Some(graphon_render::snapshot::FogMediumSnapshot {
            id: self.id,
            world_to_uvw,
            field,
            tint: Vec3::from_array(self.tint).max(Vec3::ZERO),
            density: if self.medium.mode == FogMediumMode::BakedVolume {
                self.medium.density_multiplier
            } else {
                self.density
            }
            .max(0.0),
            edge: self.medium.edge.clamp(0.0, 0.5),
            noise_strength: self.medium.noise_strength.clamp(0.0, 1.0),
        })
    }

    /// Снапшот для рендера: центр — мировая поза (после
    /// recompute_hierarchy), остальное — как есть.
    pub fn snapshot(
        &self,
        textures: &graphon_render::textures::TextureLibrary,
    ) -> graphon_render::snapshot::FogVolumeSnapshot {
        let extent = match self.shape {
            graphon_render::snapshot::VolumeShape::Sphere => Vec3::splat(self.radius.max(0.01)),
            graphon_render::snapshot::VolumeShape::Box => self.half_extents.max(Vec3::splat(0.01)),
        };
        let world_to_local = (self.transform * Mat4::from_scale(extent)).inverse();
        graphon_render::snapshot::FogVolumeSnapshot {
            center: self.transform.col(3).truncate(),
            radius: self.radius.max(0.01),
            tint: Vec3::from_array(self.tint),
            density: self.density.max(0.0),
            shader: if self.uses_graph() { self.shader } else { 0 },
            texture_layer: self.texture.as_deref().and_then(|n| textures.id_of(n)),
            atlas: [self.atlas[0].max(1), self.atlas[1].max(1)],
            steps: self.steps.clamp(4, 64),
            shadow_steps: self.shadow_steps.min(8),
            shadow_distance: self.shadow_distance.clamp(0.1, 100.0),
            world_to_local,
            shape: if self.medium.mode == crate::scene::FogMediumMode::Sphere {
                graphon_render::snapshot::VolumeShape::Sphere
            } else {
                self.shape
            },
        }
    }
}

impl World {
    /// Apply only the scene's fog environment when changing the editor's
    /// active scene. Local entities stay registered to their own scenes.
    pub(crate) fn apply_scene_fog(&mut self, scene: &crate::scene::SceneFogSettings) {
        self.fog = scene.to_snapshot();
        self.fog_enabled = scene.global_enabled.unwrap_or(self.legacy_fog_pref);
        self.local_fog_enabled = scene.local_enabled;
        self.fog_authored = scene.clone();
        self.fog_migration_warning = scene.migration_warning();
        self.fog_noise = scene.noise.as_ref().and_then(|rel| {
            let path = crate::asset_mounts::resolve_rel(rel)
                .unwrap_or_else(|| std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(rel));
            match crate::fog_noise::load_fog_noise(&path) {
                Ok(noise) => Some(noise),
                Err(e) => {
                    log::warn!("Шум тумана «{rel}»: {e}");
                    None
                }
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        asset_ids::AssetRegistry,
        scene::{FogMediumMode, SceneData},
    };
    #[test]
    fn fog_switch_matrix_survives_scene_prefs_play_stop_and_extract() {
        for global in [false, true] {
            for local in [false, true] {
                let mut authored = SceneData::demo();
                authored.fog.global_enabled = Some(global);
                authored.fog.local_enabled = local;
                let registry = AssetRegistry::empty();
                let doc = authored.to_ges_string(None).unwrap();
                let scene = SceneData::from_ges_str(&doc, &registry).unwrap();
                let mut world = World::from_scene_in(&scene, &registry);
                world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
                    fog_enabled: !global,
                    ..Default::default()
                });
                let saved_edit_state = world.snapshot();
                world.start_play_with_simulation(false);
                world.fog_enabled = !global;
                world.local_fog_enabled = !local;
                world.play_physics = None; // Do not publish a replay artifact.
                world.stop_play();
                world.restore(saved_edit_state);
                let snap = world.extract(1.0, 50.0, 0.1, 100.0);
                assert_eq!((snap.fog_enabled, snap.local_fog_enabled), (global, local));
                assert_eq!(!snap.fog_volumes.is_empty(), local);
                let saved = SceneData::from_world(&world);
                assert_eq!(saved.fog.global_enabled, Some(global));
                assert_eq!(saved.fog.local_enabled, local);
            }
        }
    }

    #[test]
    fn fog_noise_source_round_trips_and_old_scenes_use_auto() {
        use graphon_render::snapshot::FogNoiseMode;
        let reg = AssetRegistry::empty();
        let mut scene = SceneData::demo();
        for (mode, key) in [
            (FogNoiseMode::Auto, ""),
            (FogNoiseMode::Volume3d, "volume_3d"),
            (FogNoiseMode::Masked3d, "masked_3d"),
        ] {
            scene.fog.noise_mode = mode;
            let world = World::from_scene_in(&scene, &reg);
            assert_eq!(world.fog.noise_mode, mode);
            let yaml = serde_yaml_ng::to_string(&SceneData::from_world(&world).fog).unwrap();
            if mode.is_auto() {
                assert!(!yaml.contains("noise_mode:"));
            } else {
                assert!(yaml.contains(&format!("noise_mode: {key}")));
            }
            let saved: crate::scene::SceneFogSettings = serde_yaml_ng::from_str(&yaml).unwrap();
            assert_eq!(saved.to_snapshot().noise_mode, mode);
        }
        assert!(serde_yaml_ng::from_str::<FogNoiseMode>("bad_mode").is_err());
    }

    #[test]
    fn fog_phase_scene_roundtrip_normalizes_invalid_values() {
        let reg = AssetRegistry::empty();
        let mut scene = SceneData::demo();
        assert_eq!(scene.fog.to_snapshot().anisotropy, 0.0);
        for (input, expected) in [
            (0.65, 0.65),
            (-0.75, -0.75),
            (2., 0.95),
            (-1., -0.95),
            (f32::NAN, 0.),
        ] {
            scene.fog.anisotropy = input;
            let world = World::from_scene_in(&scene, &reg);
            assert_eq!(world.fog.anisotropy, expected);
            let saved = SceneData::from_world(&world);
            assert_eq!(saved.fog.anisotropy, expected);
            let yaml = serde_yaml_ng::to_string(&saved.fog).unwrap();
            let reloaded: crate::scene::SceneFogSettings = serde_yaml_ng::from_str(&yaml).unwrap();
            assert_eq!(reloaded.to_snapshot().anisotropy, expected);
        }
    }

    #[test]
    fn fog_scene_install_uses_legacy_preference_only_for_implicit_scenes() {
        let reg = AssetRegistry::empty();
        let implicit = SceneData::demo();
        let mut world = World::from_scene_in(&implicit, &reg);
        world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
            fog_enabled: false,
            ..Default::default()
        });
        assert!(!world.fog_enabled && world.local_fog_enabled);
        let mut explicit = implicit.clone();
        explicit.fog.global_enabled = Some(true);
        explicit.fog.local_enabled = false;
        world.install_prepared_world(World::from_scene_in(&explicit, &reg));
        assert!(world.fog_enabled && !world.local_fog_enabled);
        assert!(!world.render_prefs().fog_enabled);
        world.install_prepared_world(World::from_scene_in(&implicit, &reg));
        assert!(!world.fog_enabled && world.local_fog_enabled);
        world.set_global_fog_enabled(true);
        assert_eq!(SceneData::from_world(&world).fog.global_enabled, Some(true));
    }

    #[test]
    fn fog_oriented_boxes_baked_fields_and_graphs_are_exclusive() {
        use graphon_render::snapshot::{FogFieldFormat, FogFieldSnapshot};
        let scene = SceneData::demo();
        let mut world = World::from_scene_in(&scene, &AssetRegistry::empty());
        let mut node = FogVolumeNode::default();
        node.id = 235;
        node.half_extents = Vec3::new(1.0, 3.0, 5.0);
        node.local = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 1.5, 0.75),
            glam::Quat::from_rotation_y(0.87),
            Vec3::new(7.0, -4.0, 2.0),
        );
        node.transform = node.local;
        node.medium.mode = FogMediumMode::Box;
        world.fog_volume_nodes = vec![node];
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!(snap.fog_volumes.is_empty());
        let m = &snap.fog_media[0];
        let n = &mut world.fog_volume_nodes[0];
        for corner in [Vec3::splat(-1.0), Vec3::new(1.0, -1.0, 1.0), Vec3::ZERO] {
            let w = n.transform.transform_point3(corner * n.half_extents);
            assert!(m
                .world_to_uvw
                .transform_point3(w)
                .abs_diff_eq(corner * 0.5 + Vec3::splat(0.5), 2e-6));
        }
        n.medium.mode = FogMediumMode::BakedVolume;
        n.medium.bake.baked_uid = 413;
        n.medium.bake.baked_fingerprint = 3;
        assert!(n.medium_snapshot().is_none());
        n.field = Some(FogFieldSnapshot {
            uid: 412,
            revision: 3,
            size: [1, 1, 1],
            format: FogFieldFormat::R8Unorm,
            scale: 0.1,
            data: vec![255].into(),
        });
        assert!(n.medium_snapshot().is_none());
        n.field.as_mut().unwrap().uid = 413;
        assert_eq!(n.medium_snapshot().unwrap().field.unwrap().revision, 3);
        assert_eq!(n.medium_snapshot().unwrap().density, 1.0);
        n.medium.bake.baked_fingerprint = 99;
        assert!(n.medium_snapshot().is_none());
        n.medium.bake.baked_fingerprint = 3;
        world.local_fog_enabled = false;
        let off = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!(!off.local_fog_enabled);
        assert_eq!(
            off.fog_media.len(),
            1,
            "metadata retained, render gate disabled"
        );
        world.local_fog_enabled = true;
        let n = &mut world.fog_volume_nodes[0];
        n.medium.mode = FogMediumMode::ShaderGraph;
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!(snap.fog_media.is_empty() && snap.fog_volumes.is_empty());
        world.fog_volume_nodes[0].medium.mode = FogMediumMode::Sphere;
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!(snap.fog_media.is_empty());
        assert_eq!(snap.fog_volumes.len(), 1);
    }
}
