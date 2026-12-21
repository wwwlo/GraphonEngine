use super::*;

struct Temp(std::path::PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("graphon-import-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn png(root: &Path) -> PathBuf {
    let path = root.join("fixture.png");
    let file = std::fs::File::create(&path).unwrap();
    let mut enc = png::Encoder::new(file, 8, 8);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(&[180, 90, 45, 50].repeat(64))
        .unwrap();
    path
}

#[test]
fn old_meta_keeps_the_same_fingerprint_and_gtx_output() {
    let old: TextureSettings = serde_yaml_ng::from_str("preset: albedo").unwrap();
    let bytes = b"albedo\0boxauto\x02\0\x01normal";
    assert_eq!(tex_settings_fingerprint(&old), fnv1a(bytes));
    let dir = Temp::new("legacy");
    let path = png(&dir.0);
    let initial = build_gtex(&path, &old).unwrap();
    let current = build_gtex(&path, &TextureSettings::default()).unwrap();
    assert_eq!(initial.format, current.format);
    assert_eq!(
        initial.levels.iter().map(|m| &m.data).collect::<Vec<_>>(),
        current.levels.iter().map(|m| &m.data).collect::<Vec<_>>()
    );
}

#[test]
fn color_and_alpha_tools_have_independent_numeric_effects() {
    let apply = |mut px: [u8; 4], adjustment: TextureAdjustments| {
        adjustment.apply_rgba8(&mut px, true, false);
        px
    };
    let def = TextureAdjustments::default();
    assert_eq!(
        apply(
            [64, 64, 64, 90],
            TextureAdjustments {
                brightness_curve: 2.0,
                ..def.clone()
            }
        ),
        [16, 16, 16, 90]
    );
    assert_eq!(
        apply(
            [128, 64, 0, 90],
            TextureAdjustments {
                rgb_curve: 2.0,
                ..def.clone()
            }
        ),
        [64, 16, 0, 90]
    );
    assert_eq!(
        apply(
            [255, 0, 0, 90],
            TextureAdjustments {
                hue: 120.0,
                ..def.clone()
            }
        ),
        [0, 255, 0, 90]
    );
    assert_eq!(
        apply(
            [255, 0, 0, 90],
            TextureAdjustments {
                saturation: 0.0,
                ..def.clone()
            }
        ),
        [54, 54, 54, 90]
    );
    let vibrance = TextureAdjustments {
        vibrance: 1.0,
        ..def.clone()
    };
    assert_eq!(apply([255, 0, 0, 90], vibrance.clone()), [255, 0, 0, 90]);
    let weak = apply([128, 100, 100, 90], vibrance);
    assert!(weak[0] > 128 && weak[1] < 100);
    let chroma = TextureAdjustments {
        chroma_key: true,
        chroma_threshold: 0.04,
        min_alpha: 0.25,
        max_alpha: 0.75,
        ..def.clone()
    };
    assert_eq!(apply([2, 250, 6, 255], chroma.clone()), [2, 250, 6, 0]);
    assert_eq!(apply([60, 250, 0, 128], chroma), [60, 250, 0, 128]);
    let data = TextureAdjustments {
        brightness: 2.0,
        hue: 120.0,
        chroma_key: true,
        ..def
    };
    let mut normal = [0, 255, 0, 128];
    data.apply_rgba8(&mut normal, false, false);
    assert_eq!(normal, [0, 255, 0, 128]);
}

#[test]
fn explicit_apply_on_unloaded_texture_preserves_source_uid_and_inspection_is_read_only() {
    let dir = Temp::new("explicit");
    let path = png(&dir.0);
    let source = std::fs::read(&path).unwrap();
    let stats = inspect_texture(&path);
    assert_eq!(stats.source, Some((8, 8)));
    assert!(stats.cooked.is_none());
    assert!(crate::texture_picker::read_import_thumbnail(path.to_str().unwrap()).is_some());
    assert!(!asset_ids::meta_path_of(&path).exists());
    assert!(!dir.0.join(asset_ids::RUNTIMES_DIR).exists());

    let rec = asset_ids::refresh_meta(&path, asset_ids::MetaKind::Texture)
        .unwrap()
        .record;
    let mut world = crate::world::World::new();
    let layers = (world.textures.len(), world.textures_data.len());
    let st = TextureSettings {
        discard_alpha: true,
        lod_bias: 1,
        ..Default::default()
    };
    world
        .apply_texture_import_settings(&dir.0, "fixture.png", &st)
        .unwrap();
    assert_eq!(layers, (world.textures.len(), world.textures_data.len()));
    let updated = asset_ids::read_meta(&path).unwrap();
    assert_eq!(updated.uid, rec.uid);
    assert_eq!(updated.tex, Some(st));
    assert_eq!(std::fs::read(&path).unwrap(), source);
    let cooked = inspect_texture(&path).cooked.unwrap();
    assert_eq!((cooked.width, cooked.height, cooked.mip_count), (4, 4, 3));
    assert_eq!(
        cooked.format, "Bc1",
        "discard alpha chooses the opaque codec"
    );
    assert_eq!(cooked.payload_bytes, 24);
}

#[test]
fn mip_bias_respects_block_layout_and_rejects_missing_chain() {
    let dir = Temp::new("mip-bias");
    let path = png(&dir.0);
    let mut settings = TextureSettings {
        lod_bias: 2,
        ..Default::default()
    };
    let image = build_gtex(&path, &settings).unwrap();
    assert_eq!((image.width, image.height, image.levels.len()), (2, 2, 2));
    assert_eq!(image.format, GtexFormat::Rgba8);
    asset_from_image("native", image).unwrap();
    settings.mipmap = "none".into();
    assert!(build_gtex(&path, &settings).is_err());
}

#[test]
fn hdr_without_compression_keeps_float_above_one() {
    let dir = Temp::new("hdr");
    let path = dir.0.join("scene.hdr");
    let hdr = [image::Rgb([4.0, 0.5, 2.0]); 8 * 8];
    let file = std::fs::File::create(&path).unwrap();
    image::codecs::hdr::HdrEncoder::new(file)
        .encode(&hdr, 8, 8)
        .unwrap();
    let settings = TextureSettings {
        preset: "hdr".into(),
        quality: "none".into(),
        mipmap: "none".into(),
        ..Default::default()
    };
    let cooked = build_gtex(&path, &settings).unwrap();
    assert_eq!(cooked.format, GtexFormat::Rgba16f);
    assert!(!cooked.srgb);
    assert_eq!(cooked.levels.len(), 1);
    assert_eq!(
        &cooked.levels[0].data[..2],
        &tex_codec::f16_bits_from_f32(4.0).to_le_bytes()
    );
}

#[test]
fn explicit_apply_blocks_mounted_override_and_preserves_loaded_role_slots() {
    use std::sync::Arc;
    let base = Temp::new("base");
    let overlay = Temp::new("overlay");
    let folder = base.0.join("textures/collision");
    std::fs::create_dir_all(&folder).unwrap();
    let path = png(&folder);
    let rel = "textures/collision/fixture.png";
    let mod_dir = overlay.0.join("textures/collision");
    std::fs::create_dir_all(&mod_dir).unwrap();
    let overridden = png(&mod_dir);
    let (mounts, _) = crate::asset_mounts::AssetMounts::build(
        &base.0,
        &[crate::asset_mounts::ModMount {
            id: "fixture".into(),
            root: overlay.0.clone(),
        }],
    );
    assert!(texture_import_target_in(&base.0, rel, Some(&mounts)).is_err());
    let alternate_base = crate::asset_mounts::AssetMounts::build(&overlay.0, &[]).0;
    assert!(texture_import_target_in(&base.0, rel, Some(&alternate_base)).is_err());
    assert!(texture_import_target_in(&base.0, overridden.to_str().unwrap(), None).is_err());
    assert!(!asset_ids::meta_path_of(&path).exists());
    assert!(!asset_ids::meta_path_of(&overridden).exists());
    assert_eq!(texture_import_target_in(&base.0, rel, None).unwrap(), path);
    let mut world = crate::world::World::new();
    let key = format!("{}/{}", base.0.file_name().unwrap().to_string_lossy(), rel);
    let color = Arc::make_mut(&mut world.textures).push(key.clone(), &[0u8; 16], 2, 2);
    let data = Arc::make_mut(&mut world.textures_data).push(rel.into(), &[0u8; 16], 2, 2);
    let settings = TextureSettings {
        quality: "none".into(),
        discard_alpha: true,
        ..Default::default()
    };
    world
        .apply_texture_import_settings(&base.0, rel, &settings)
        .unwrap();
    assert_eq!(world.textures.id_of(&key), Some(color));
    assert_eq!(world.textures_data.id_of(rel), Some(data));
    for (library, index) in [(&world.textures, color), (&world.textures_data, data)] {
        assert_eq!(
            &library.asset(index as usize).native.as_ref().unwrap().mips[0].bytes[..4],
            &[180, 90, 45, 255]
        );
    }
    assert!(!asset_ids::meta_path_of(&overridden).exists());
}
