#[cfg(test)]
mod advanced_post_acceptance {
    use crate::{asset_ids::AssetRegistry, scene::SceneData, world::World};
    #[test]
    fn legacy_defaults_and_authored_effects_survive_real_ges() {
        let reg = AssetRegistry::empty();
        let original = SceneData::empty().to_ges_string(None).unwrap();
        assert!(!original.contains("advanced_post:"));
        let doc=original.replacen("settings:\n","settings:\n  advanced_post:\n    motion_blur: {enabled: true, shutter_angle: 90}\n    bokeh_dof: {enabled: true, focal_length_mm: 80}\n    local_exposure: {strength: 0.6}\n    lut3d: {enabled: true, intensity: 0.2}\n    lut_asset: {uid: 111, path: color/missing.cube}\n",1);
        let scene = SceneData::from_ges_str(&doc, &reg).unwrap();
        let saved = scene.to_ges_string(None).unwrap();
        assert!(
            saved.contains("advanced_post:"),
            "authored effects were discarded"
        );
        assert_eq!(SceneData::from_ges_str(&saved, &reg).unwrap(), scene);
        let mut world = World::from_scene(&scene);
        let snap = world.extract(1., 60., 0.1, 100.);
        assert!(snap.post.motion_blur.enabled && snap.post.bokeh_dof.enabled);
        assert_eq!(snap.post.motion_blur.shutter_angle, 90.);
        assert_eq!(snap.post.bokeh_dof.focal_length_mm, 80.);
        assert_eq!(snap.post.local_exposure.strength, 0.6);
        assert_eq!(snap.post.lut3d.intensity, 0.2);
        assert!(snap.lut3d_asset.is_none());
        world.dof_enabled = false;
        let off = world.extract(1., 60., 0.1, 100.);
        assert!(!off.post.bokeh_dof.enabled);
        assert_eq!(off.post.dof_max_coc, 0.);
        world.replace_with_scene(&SceneData::empty());
        assert_eq!(world.advanced_post_state(), Default::default());
    }
}

#[test]
fn advanced_post_lut_rejects_escaping_and_non_cube_build_dependencies() {
    let root = std::env::temp_dir();
    for invalid in [
        "../secret.cube",
        "D:/assets/trick.cube",
        "//host/share/foo.cube",
        "grades/../outside.cube",
        "color/typo.png",
        "grade:stream.cube",
    ] {
        assert_eq!(super::cube_dependency(&root, invalid), None, "{invalid}");
    }
    assert_eq!(
        super::cube_dependency(&root, "assets/grades/arbitrary_missing.CUBE"),
        Some("grades/arbitrary_missing.CUBE".into())
    );
}

#[test]
fn lens_post_real_ges_keeps_all_modes_and_invalid_authored_mask() {
    use crate::{asset_ids::AssetRegistry, scene::SceneData, world::World};
    let original = SceneData::empty().to_ges_string(None).unwrap();
    assert!(!original.contains("advanced_post:"));
    let source=original.replacen("settings:\n","settings:\n  advanced_post:\n    lens_dirt: {enabled: true, intensity: 1.75}\n    dirt_mask: {path: masks/missing.png, uid: 19}\n    anamorphic_streaks: {enabled: true, length_px: 38, threshold: 1.5}\n    lens_distortion: {enabled: true, strength: -0.75}\n    sharpen_deblur: {mode: Deblur, strength: 0.25}\n",1);
    let reg = AssetRegistry::empty();
    let scene = SceneData::from_ges_str(&source, &reg).unwrap();
    let doc = scene.to_ges_string(None).unwrap();
    assert!(doc.contains("lens_dirt:") && doc.contains("lens_distortion:"));
    assert_eq!(SceneData::from_ges_str(&doc, &reg).unwrap(), scene);
    let mut world = World::from_scene(&scene);
    assert_eq!(world.advanced_post_state(), scene.advanced_post);
    let snap = world.extract(1., 60., 0.1, 100.);
    assert!(snap.lens_dirt_mask.is_none() && !snap.post.lens_dirt.enabled);
    assert!(snap.post.anamorphic_streaks.enabled && snap.post.lens_distortion.enabled);
    assert_eq!(snap.post.lens_distortion.strength, -0.75);
    assert_eq!(
        snap.post.sharpen_deblur.mode,
        graphon_render::SharpenDeblurMode::Deblur
    );
    let mut builtin = world.advanced_post_state();
    builtin.dirt_mask = None;
    world.apply_advanced_post(&builtin);
    let snap = world.extract(1., 60., 0.1, 100.);
    assert!(snap.post.lens_dirt.enabled && snap.lens_dirt_mask.is_none());
    world.replace_with_scene(&SceneData::empty());
    assert_eq!(world.advanced_post_state(), Default::default());
}

#[test]
fn kuwahara_sparse_scene_roundtrip_extract_and_reset() {
    use crate::{asset_ids::AssetRegistry, scene::SceneData, world::World};
    let original = SceneData::empty().to_ges_string(None).unwrap();
    assert!(!original.contains("kuwahara:"));
    let source = original.replacen(
        "settings:\n",
        "settings:\n  advanced_post:\n    kuwahara: {enabled: true, radius: 7, strength: 0.65}\n",
        1,
    );
    let reg = AssetRegistry::empty();
    let scene = SceneData::from_ges_str(&source, &reg).unwrap();
    let saved = scene.to_ges_string(None).unwrap();
    assert!(saved.contains("kuwahara:"));
    assert_eq!(SceneData::from_ges_str(&saved, &reg).unwrap(), scene);
    let mut world = World::from_scene(&scene);
    let got = world.extract(1., 60., 0.1, 100.).post.kuwahara;
    assert!(got.enabled);
    assert_eq!((got.radius, got.strength), (7, 0.65));
    assert_eq!(world.advanced_post_state().kuwahara, got);
    world.replace_with_scene(&SceneData::empty());
    assert_eq!(
        world.extract(1., 60., 0.1, 100.).post.kuwahara,
        Default::default()
    );
}
