use super::{AssetRegistry, SceneData, TempDir, World};
use crate::world::SkyMode;
use graphon_render::snapshot::SkySource;
use std::path::Path;

fn hdr(path: &Path, red: u8, green: u8) {
    let mut bytes = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n".to_vec();
    bytes.extend([red, green, 0, 129]);
    std::fs::write(path, bytes).unwrap();
}

fn write_graph(path: &Path) {
    std::fs::write(
        path,
        graphon_render::ShaderGraph::new_sky("sky")
            .to_gsg_string()
            .unwrap(),
    )
    .unwrap();
}

fn selected(world: &World) -> SkySource {
    world.extract(1.0, 50.0, 0.1, 80.0).sky_source
}

#[test]
fn both_paths_roundtrip_and_only_active_source_is_loaded() {
    let t = TempDir::new("sky_both_refs");
    let graph = t.0.join("sky.gsg");
    let env = t.0.join("sky.hdr");
    write_graph(&graph);
    hdr(&env, 128, 0);
    let mut scene = SceneData::demo();
    scene.sky_graph_rel = Some(graph.to_str().unwrap().into());
    scene.sky_env_rel = Some(env.to_str().unwrap().into());
    scene.sky_env_intensity = 0.25;
    let mut world = World::from_scene(&scene);
    assert!(matches!(selected(&world), SkySource::Procedural));
    assert!(
        !graph.with_extension("gsg.meta").exists(),
        "inactive graph must not be opened"
    );
    world.set_sky_mode(SkyMode::Graph).unwrap();
    assert!(matches!(selected(&world), SkySource::Graph(Some(_))));
    world.set_sky_mode(SkyMode::Procedural).unwrap();
    assert!(matches!(selected(&world), SkySource::Procedural));
    world.set_sky_mode(SkyMode::Hdri).unwrap();
    let red_source = selected(&world);
    let red = red_source.hdri().unwrap();
    assert_eq!(&red.rgba_f16[..6], &[0, 60, 0, 0, 0, 0]);
    assert!(std::sync::Arc::ptr_eq(
        &red.rgba_f16,
        &selected(&world).hdri().unwrap().rgba_f16
    ));
    world.set_sky_mode(SkyMode::Procedural).unwrap();
    assert!(matches!(selected(&world), SkySource::Procedural));
    hdr(&env, 0, 128);
    world.set_sky_mode(SkyMode::Hdri).unwrap();
    let green = selected(&world);
    assert_ne!(red.key, green.hdri().unwrap().key);
    assert_eq!(&green.hdri().unwrap().rgba_f16[..6], &[0, 0, 0, 60, 0, 0]);
    world.set_sky_mode(SkyMode::Procedural).unwrap();
    let saved = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let back = SceneData::from_ges_str(&saved, &AssetRegistry::empty()).unwrap();
    assert_eq!(back.sky_mode, SkyMode::Procedural);
    assert_eq!(back.sky_env_intensity, 0.25);
    assert_eq!(back.sky_graph_rel, scene.sky_graph_rel);
    assert_eq!(back.sky_env_rel, scene.sky_env_rel);
}

#[test]
fn missing_or_replaced_asset_never_reuses_previous_sky() {
    let t = TempDir::new("sky_reload");
    let mut world = World::from_scene(&SceneData::demo());
    let root = t.0.as_path();
    let graph = root.join("missing.gsg");
    let env = root.join("sky.hdr");
    let graph_path = graph.to_str().unwrap();
    let env_path = env.to_str().unwrap();
    hdr(&env, 128, 0);
    world.select_sky_hdri(env_path.into()).unwrap();
    assert!(matches!(selected(&world), SkySource::Hdri(Some(_))));
    assert!(world.select_sky_graph(graph_path.into()).is_err());
    assert!(matches!(selected(&world), SkySource::Graph(None)));
    assert!(!graph.with_extension("gsg.meta").exists());
    write_graph(&graph);
    world.reimport_asset_in(root, graph_path).unwrap();
    assert!(matches!(selected(&world), SkySource::Graph(Some(_))));
    std::fs::write(&graph, "invalid graph!").unwrap();
    assert!(world.reimport_asset_in(root, graph_path).is_err());
    assert!(matches!(selected(&world), SkySource::Graph(None)));
    std::fs::remove_file(&env).unwrap();
    assert!(world.set_sky_mode(SkyMode::Hdri).is_err());
    assert!(matches!(selected(&world), SkySource::Hdri(None)));
    hdr(&env, 0, 128);
    world.refresh_sky_after_rescan(root);
    assert_eq!(
        &selected(&world).hdri().unwrap().rgba_f16[..6],
        &[0, 0, 0, 60, 0, 0]
    );
    let moved = root.join("renamed.hdr");
    std::fs::rename(&env, &moved).unwrap();
    world.refresh_sky_after_rescan(root);
    assert!(matches!(selected(&world), SkySource::Hdri(None)));
    assert_eq!(world.sky_hdri_path(), Some(env_path));
    assert_eq!(world.sky_graph_path(), Some(graph_path));
    std::fs::rename(&moved, &env).unwrap();
    world.refresh_sky_after_rescan(root);
    assert!(matches!(selected(&world), SkySource::Hdri(Some(_))));
}

#[test]
fn active_hdri_reimport_detects_shape_with_unchanged_texels() {
    fn write_uniform(path: &Path, width: u32, height: u32) {
        let header = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n");
        let mut bytes = header.into_bytes();
        for _ in 0..width * height {
            bytes.extend([128u8, 0, 0, 129]);
        }
        std::fs::write(path, bytes).unwrap();
    }
    let dir = TempDir::new("sky_shape");
    let file = dir.0.join("shape.hdr");
    let path = file.to_str().unwrap();
    write_uniform(&file, 2, 1);
    let mut world = World::from_scene(&SceneData::demo());
    world.select_sky_hdri(path.into()).unwrap();
    let before = selected(&world);
    let before = before.hdri().unwrap();
    write_uniform(&file, 1, 2);
    // This is the same refresh invoked by the watcher, before ordinary texture import.
    world.reload_selected_sky(&dir.0).unwrap();
    let after = selected(&world);
    let after = after.hdri().unwrap();
    assert_eq!((after.width, after.height), (1, 2));
    assert_eq!(*before.rgba_f16, *after.rgba_f16);
    assert_ne!(before.key, after.key);
    assert_ne!(after.key, 0);
}

#[test]
fn legacy_sky_defaults() {
    let saved = SceneData::demo().to_ges_string(None).unwrap();
    let scene = SceneData::from_ges_str(&saved, &AssetRegistry::empty()).unwrap();
    assert_eq!(scene.sky_mode, SkyMode::Procedural);
    assert!(!scene.to_ges_string(None).unwrap().contains("atmosphere:"));
}

#[test]
fn atmosphere_roundtrip_and_stop() {
    use graphon_render::atmosphere::CloudMode;
    let mut scene = SceneData::demo();
    scene.sky_mode = SkyMode::Atmosphere;
    scene.sky_env_rel = Some("sky.hdr".into());
    scene.sky_graph_rel = Some("sky.gsg".into());
    scene.atmosphere.mie = 2.25;
    scene.atmosphere.clouds.mode = CloudMode::Dynamic2D;
    scene.atmosphere.clouds.wind_mps = [-11., 9.];
    let mut world = World::from_scene(&scene);
    let snap = world.snapshot();
    world.atmosphere.mie = 5.;
    world.set_sky_mode(SkyMode::Procedural).unwrap();
    world.restore(snap);
    assert_eq!(selected(&world).atmosphere(), Some(scene.atmosphere));
    let text = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
    assert_eq!(back.sky_mode, SkyMode::Atmosphere);
    assert_eq!(back.atmosphere, scene.atmosphere);
    assert_eq!(back.sky_env_rel, scene.sky_env_rel);
    assert_eq!(back.sky_graph_rel, scene.sky_graph_rel);
}

#[test]
fn sky_effects_roundtrip_and_stop() {
    use graphon_render::atmosphere::{AuroraMode, CloudMode};
    let mut scene = SceneData::demo();
    scene.sky_mode = SkyMode::Atmosphere;
    scene.atmosphere.clouds.mode = CloudMode::Dynamic2D;
    let legacy = scene.to_ges_string(None).unwrap();
    assert!(!legacy.contains("aurora:") && !legacy.contains("moisture:"));
    let back = SceneData::from_ges_str(&legacy, &AssetRegistry::empty()).unwrap();
    assert_eq!(back.atmosphere, scene.atmosphere);
    scene.atmosphere.aurora.mode = AuroraMode::Volumetric;
    scene.atmosphere.aurora.color = [0.2, 0.6, 0.4];
    scene.atmosphere.aurora.speed_mps = -225.;
    scene.atmosphere.aurora.height_m = 94000.;
    scene.atmosphere.aurora.intensity = 2.5;
    scene.atmosphere.moisture = 0.72;
    let mut world = World::from_scene(&scene);
    let snap = world.snapshot();
    world.atmosphere = Default::default();
    world.restore(snap);
    assert_eq!(
        selected(&world).atmosphere(),
        Some(scene.atmosphere.resolved())
    );
    let text = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
    assert_eq!(back.atmosphere, scene.atmosphere);
    world.atmosphere.aurora.mode = AuroraMode::Off;
    assert_eq!(
        selected(&world).atmosphere().unwrap().clouds.mode,
        CloudMode::Dynamic2D
    );
}

#[test]
fn volumetric_clouds_serde_and_defaults() {
    use graphon_render::atmosphere::{CloudMode, CloudProfile};
    let mut scene = SceneData::demo();
    scene.sky_mode = SkyMode::Atmosphere;
    scene.atmosphere.clouds.mode = CloudMode::Volumetric;
    scene.atmosphere.clouds.seed = 4242;
    scene.atmosphere.clouds.profile = CloudProfile::Medium;
    scene.atmosphere.clouds.base_m = 1500.;
    scene.atmosphere.clouds.thickness_m = 900.;
    scene.atmosphere.clouds.wind_mps = [-7., 13.];
    let mut world = World::from_scene(&scene);
    let snap = world.snapshot();
    world.atmosphere.clouds.seed = 99;
    world.set_sky_mode(SkyMode::Procedural).unwrap();
    world.restore(snap);
    assert_eq!(selected(&world).atmosphere(), Some(scene.atmosphere));

    let text = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
    assert_eq!(back.atmosphere, scene.atmosphere);

    // Older saves without the new cloud fields deserialize with serde defaults.
    let legacy: String = text
        .lines()
        .filter(|line| {
            let t = line.trim_start();
            !t.starts_with("seed:") && !t.starts_with("profile:")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let legacy_scene = SceneData::from_ges_str(&legacy, &AssetRegistry::empty()).unwrap();
    assert_eq!(legacy_scene.atmosphere.clouds.mode, CloudMode::Volumetric);
    assert_eq!(legacy_scene.atmosphere.clouds.seed, 0);
    assert_eq!(
        legacy_scene.atmosphere.clouds.profile,
        CloudProfile::default()
    );
    assert_eq!(legacy_scene.atmosphere.clouds.wind_mps, [-7., 13.]);
}
