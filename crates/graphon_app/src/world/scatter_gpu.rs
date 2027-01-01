//! Serialize procedural scatter areas as bounded GPU tile descriptors instead of
//! extracting a separate InstanceSnapshot for each generated blade.
//! Legacy authored point layers remain on the existing compatibility path.

use super::World;
use glam::Mat4;
use graphon_render::procedural_scatter::{
    pack_planar_object_template, ScatterScene, ScatterTile, ScatterVariant,
};
use graphon_render::snapshot::InstanceSnapshot;

impl World {
    pub(crate) fn procedural_scatter_snapshot(&self, order: &[(usize, usize)], slots: &graphon_render::snapshot::PlanarSlotMap) -> ScatterScene {
        let mut scene = ScatterScene::default();
        let mut offset = 0u32;
        for (key, object) in self.ordered_render_sources(order) {
            if !object.enabled
                || !self.simulation_rendering_enabled(object.id)
                || !self.visible_in_editor(object.id)
            {
                continue;
            }
            let Some(host) = &object.scatter else {
                continue;
            };
            let seed_id = self.scatter_seed(key);
            for (layer_index, layer) in host.layers.iter().enumerate() {
                if layer.procedural_tiles.is_empty() {
                    continue;
                }
                let Some(kind) = host.types.get(layer.type_index) else {
                    log::error!(
                        "GPU scatter object {} layer {} missing type",
                        object.id,
                        layer_index
                    );
                    continue;
                };
                if kind.variants.is_empty() {
                    log::error!(
                        "GPU scatter object {} layer {} has no mesh variants",
                        object.id,
                        layer_index
                    );
                    continue;
                }
                let mut prototypes = Vec::with_capacity(kind.variants.len());
                for variant in &kind.variants {
                    let asset = (variant.material_asset != 0)
                        .then(|| self.resolve_material_asset(variant.material_asset))
                        .flatten();
                    let (material, transparent) = match asset {
                        Some(ref resolved) => (resolved.snapshot(), resolved.transparent),
                        None if variant.material_asset != 0 => (
                            graphon_render::snapshot::MaterialSnapshot::missing_asset(),
                            false,
                        ),
                        None => match &variant.material {
                            Some(material) => (*material, false),
                            None => (object.instance.material, object.instance.transparent),
                        },
                    };
                    if !material.base_pass || transparent {
                        panic!(
                            "GPU scatter tile requires an opaque base-pass; object={} layer={} mesh={:?}",
                            object.id, layer_index, variant.mesh
                        );
                    }
                    let prototype = InstanceSnapshot {
                        mesh: variant.mesh,
                        model: Mat4::IDENTITY,
                        prev_model: Mat4::IDENTITY,
                        material,
                        transparent,
                        cast_shadows: object.instance.cast_shadows,
                        skin_base: if self.meshes.skin_of(variant.mesh).is_some() {
                            graphon_render::anim::SKIN_UNBOUND
                        } else {
                            0
                        },
                        section: 0,
                        sectioned: false,
                        object_id: crate::scene::derived_id(seed_id, layer_index as u64 + 1),
                        lod_override: None,
                        lod_fade: 0.,
                        morph_weights: Vec::new(),
                        refl_probe: 0,
                    };
                    let index = u32::try_from(scene.templates.len())
                        .expect("scatter template database exceeds u32");
                    scene
                        .templates
                        .push(pack_planar_object_template(&prototype, &self.meshes, slots.for_material(self.planar_binding_for(object.id, material.material_asset))));
                    prototypes.push((index, material.shader));
                }
                let weights: Vec<f64> = (0..kind.variants.len())
                    .map(|index| {
                        kind.variant_weights
                            .get(index)
                            .copied()
                            .filter(|value| value.is_finite() && *value >= 0.0)
                            .unwrap_or(1.0) as f64
                    })
                    .collect();
                let sum: f64 = weights.iter().sum();
                assert!(
                    sum > 0.0,
                    "procedural scatter needs a positive variant weight"
                );
                for tile in &layer.procedural_tiles {
                    if tile.candidate_count == 0 {
                        continue;
                    }
                    let [min_x, min_y, min_z] = tile.bounds_min;
                    let [max_x, max_y, max_z] = tile.bounds_max;
                    assert!(
                        tile.density.is_finite()
                            && (0.0..=1.0).contains(&tile.density)
                            && [min_x, min_y, min_z, max_x, max_y, max_z]
                                .iter()
                                .all(|v| v.is_finite())
                            && max_x > min_x
                            && max_z > min_z
                            && max_y >= min_y,
                        "procedural scatter tile {} has invalid bounds or density",
                        tile.id,
                    );
                    let mut allocated = 0u32;
                    let mut cumulative = 0.0;
                    for (variant_index, weight) in weights.iter().enumerate() {
                        cumulative += *weight / sum;
                        let next = if variant_index + 1 == weights.len() {
                            tile.candidate_count
                        } else {
                            ((tile.candidate_count as f64) * cumulative).round() as u32
                        };
                        let count = next.saturating_sub(allocated);
                        allocated = next;
                        if count == 0 {
                            continue;
                        }
                        let variant_id = u32::try_from(scene.variants.len())
                            .expect("scatter variant buffer exceeds u32");
                        scene.variants.push(ScatterVariant {
                            indices: [
                                prototypes[variant_index].0,
                                variant_index as u32,
                                prototypes[variant_index].1 as u32,
                                (prototypes[variant_index].1 >> 32) as u32,
                            ],
                            weights: [1.0, 0.0, 0.0, 0.0],
                        });
                        let stable_id = crate::scene::derived_id(
                            crate::scene::derived_id(
                                seed_id,
                                ((layer_index as u64 + 1) << 32) ^ tile.id,
                            ),
                            variant_index as u64 + 1,
                        );
                        let scale_min = kind.scale_min.max(0.001);
                        let scale_max = kind.scale_max.max(scale_min);
                        let slope_min = tile.slope_min_deg.clamp(0.0, 90.0);
                        let slope_max = tile.slope_max_deg.clamp(slope_min, 90.0);
                        scene.tiles.push(ScatterTile {
                            id_seed_version: [
                                stable_id as u32,
                                (stable_id >> 32) as u32,
                                tile.seed,
                                tile.generation,
                            ],
                            slots: [offset, count, variant_id, 1],
                            surface: [0, 0, 0, 0],
                            origin_extent: [min_x, min_z, max_x - min_x, max_z - min_z],
                            height_slope: [
                                min_y,
                                max_y,
                                slope_min.to_radians().cos(),
                                slope_max.to_radians().cos(),
                            ],
                            scale_yaw: [
                                scale_min,
                                scale_max,
                                (kind.rot_init[1] - kind.rot_range[1]).to_radians(),
                                (kind.rot_init[1] + kind.rot_range[1]).to_radians(),
                            ],
                            density_wind: [tile.density, 0.0, 0.0, min_y],
                            mask_uv: [0.0, 0.0, 1.0, 1.0],
                        });
                        offset = offset
                            .checked_add(count)
                            .expect("procedural scatter candidate count exceeds u32");
                    }
                    assert_eq!(allocated, tile.candidate_count);
                }
            }
        }
        scene
    }
}
