//! A mask is a scene asset, not a material texture. Decode once on selection or change.
use super::{asset_ids, read_asset, GesRef, World};
use graphon_render::LensDirtMask;
use std::{io::Cursor, path::Path, sync::Arc};

const MAX_EDGE: u32 = LensDirtMask::MAX_EDGE;
const MAX_INPUT: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub(crate) struct SceneDirt {
    pub(crate) selected: Option<GesRef>,
    pub(crate) mask: Option<Arc<LensDirtMask>>,
    pub(crate) error: Option<String>,
}

pub(crate) fn read_mask(
    root: &Path,
    rel: &str,
    uid: u64,
    registry: &asset_ids::AssetRegistry,
) -> Result<LensDirtMask, String> {
    let (w, h, pixels) = read_mask_pixels(root, rel, uid, registry)?;
    LensDirtMask::from_luma8(w, h, pixels)
}

pub(crate) fn read_mask_pixels(
    root: &Path,
    rel: &str,
    uid: u64,
    registry: &asset_ids::AssetRegistry,
) -> Result<(u32, u32, Vec<u8>), String> {
    let rel = crate::scene::dirt_rel(rel).ok_or("Маска должна быть PNG или JPEG внутри assets")?;
    let bytes = read_asset(
        root,
        &rel,
        uid,
        registry,
        asset_ids::MetaKind::Texture,
        MAX_INPUT,
    )?;
    let image = if rel.to_ascii_lowercase().ends_with(".png") {
        let mut reader =
            image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_EDGE);
        limits.max_image_height = Some(MAX_EDGE);
        limits.max_alloc = Some(256 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|e| e.to_string())?
    } else {
        use zune_jpeg::zune_core::{
            bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions,
        };
        let opts = DecoderOptions::default()
            .set_max_width(MAX_EDGE as usize)
            .set_max_height(MAX_EDGE as usize)
            .jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(&bytes), opts);
        decoder.decode_headers().map_err(|e| e.to_string())?;
        let info = decoder.info().ok_or("Нет заголовка JPEG")?;
        let (w, h) = (u32::from(info.width), u32::from(info.height));
        if w > MAX_EDGE || h > MAX_EDGE {
            return Err("Маска больше 4096 пикселей".into());
        }
        let pixels = decoder.decode().map_err(|e| e.to_string())?;
        if pixels.len() == (w * h) as usize {
            return Ok((w, h, pixels));
        }
        image::DynamicImage::ImageRgb8(
            image::RgbImage::from_raw(w, h, pixels).ok_or("Некорректный размер JPEG")?,
        )
    };
    // A data mask: use source RGB luminance codes; alpha does not change illumination.
    let gray = image.into_luma8();
    Ok((gray.width(), gray.height(), gray.into_raw()))
}

impl World {
    pub(crate) fn reload_scene_dirt_in(&mut self, root: &Path) {
        let s = &mut self.scene_dirt;
        s.mask = None;
        s.error = None;
        let Some(asset) = &mut s.selected else { return };
        let fallback = asset.path.strip_prefix("assets/").unwrap_or(&asset.path);
        let rel = self
            .assets
            .path_of(asset.uid)
            .unwrap_or(fallback)
            .to_owned();
        if asset.uid == 0 {
            asset.uid = self.assets.uid_of(&rel).unwrap_or_default();
        }
        asset.path = rel.clone();
        if !self.post.lens_dirt.enabled {
            return;
        }
        match read_mask(root, &rel, asset.uid, &self.assets) {
            Ok(mask) => s.mask = Some(Arc::new(mask)),
            Err(error) => {
                log::warn!("Lens Dirt <{rel}>: {error}");
                s.error = Some(error);
            }
        }
    }

    pub(crate) fn reload_selected_dirt_if_changed(&mut self, root: &Path, rel: &str) {
        self.sync_local_post_inputs_in(root, Some(rel));
        if self.scene_dirt.selected.as_ref().is_some_and(|s| {
            s.path.eq_ignore_ascii_case(rel)
                || self
                    .assets
                    .path_of(s.uid)
                    .is_some_and(|p| p.eq_ignore_ascii_case(rel))
        }) {
            self.reload_scene_dirt_in(root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lens_post_dirt_rejects_bad_dimensions_and_nonproject_paths_and_ignores_alpha() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "graphon-dirt-decoder-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("mask.png");
        let save = |w: u32, h: u32, rgba: Vec<u8>| {
            image::RgbaImage::from_raw(w, h, rgba)
                .unwrap()
                .save(&file)
                .unwrap()
        };
        save(2, 1, vec![71, 71, 71, 0, 71, 71, 71, 255]);
        let reg = asset_ids::AssetRegistry::empty();
        assert_eq!(
            read_mask(&dir, "mask.png", 0, &reg).unwrap().luma8(),
            &[71, 71]
        );
        let jpeg = dir.join("mask.jpg");
        std::fs::write(&jpeg, include_bytes!("fixtures/flat_73.jpg")).unwrap();
        assert_eq!(
            read_mask(&dir, "mask.jpg", 0, &reg).unwrap().luma8(),
            &[73; 64]
        );
        save(4097, 1, vec![7; 4097 * 4]);
        assert!(read_mask(&dir, "mask.png", 0, &reg).is_err());
        for v in [
            "../other.png",
            "D:/mask.png",
            "//host/share/mask.png",
            "mask.png:data",
            "mask.gtex",
            "mask.cube",
        ] {
            assert!(crate::scene::dirt_rel(v).is_none(), "{v}");
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_file(jpeg).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
