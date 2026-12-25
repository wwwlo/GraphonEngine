//! On disk the HDR stack uses stable effect keys, not enum ordinals.
//! Old/default scenes omit it. The renderer owns the only normalization rule.
use graphon_render::snapshot::{PostEffect, PostEffectOrder};
use serde::{Deserialize, Deserializer, Serializer};

pub(super) fn is_default(order: &PostEffectOrder) -> bool {
    *order == PostEffectOrder::default()
}

pub(super) fn serialize<S: Serializer>(
    order: &PostEffectOrder,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(order.effects().iter().map(|effect| effect.key()))
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PostEffectOrder, D::Error> {
    let keys = Vec::<String>::deserialize(deserializer)?;
    Ok(PostEffectOrder::from_effects(
        keys.iter().filter_map(|key| PostEffect::from_key(key)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{asset_ids::AssetRegistry, scene::SceneData, world::World};

    #[test]
    fn post_order_wire_normalizes_legacy_duplicates_unknowns_and_missing() {
        let reg = AssetRegistry::empty();
        let yaml = SceneData::empty().to_ges_string(None).unwrap();
        assert!(!yaml.contains("post_effect_order:"));
        assert_eq!(
            SceneData::from_ges_str(&yaml, &reg)
                .unwrap()
                .post_effect_order,
            Default::default()
        );
        let edited = yaml.replacen(
            "settings:\n",
            "settings:\n  post_effect_order: [future_effect, exposure, exposure, dof]\n",
            1,
        );
        let typed = SceneData::from_ges_str(&edited, &reg).unwrap();
        let expected =
            PostEffectOrder::from_effects([PostEffect::Exposure, PostEffect::DepthOfField]);
        assert_eq!(typed.post_effect_order, expected);
        let emitted = typed.to_ges_string(None).unwrap();
        assert!(emitted.contains("post_effect_order:"));
        assert!(!emitted.contains("future_effect"));
        assert_eq!(
            SceneData::from_ges_str(&emitted, &reg)
                .unwrap()
                .post_effect_order,
            expected
        );
    }

    #[test]
    fn post_order_survives_volumes_render_prefs_and_play_rollback() {
        let mut scene = SceneData::empty();
        let expected = PostEffectOrder::from_effects([PostEffect::Bloom]);
        scene.post_effect_order = expected;
        let mut world = World::from_scene(&scene);
        let old_prefs = world.render_prefs();
        world.apply_render_prefs(&old_prefs);
        let mut v = crate::world::PostVolumeNode {
            unbound: true,
            ..Default::default()
        };
        v.overrides.insert(
            "bloom_intensity".into(),
            graphon_render::shader_graph::SgParamValue::Scalar(0.9),
        );
        world.post_volumes.push(v);
        let snap = world.extract(16. / 9., 50., 0.1, 80.);
        assert_eq!(snap.post.order, expected);
        assert!((snap.post.bloom_intensity - 0.9).abs() < 1e-5);
        let saved = world.snapshot();
        world.post.order = Default::default();
        world.restore(saved);
        assert_eq!(world.post.order, expected);
        world.replace_with_scene(&SceneData::empty());
        assert_eq!(world.post.order, Default::default());
    }
}
