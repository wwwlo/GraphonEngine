//! Load selected LUTs on scene/asset events; render extraction only clones an Arc.
use super::World;
use crate::{
    asset_ids::{self, AssetRegistry},
    scene::{AdvancedPost, GesRef},
};
use graphon_render::lut3d::{CubeLut, MAX_CUBE_BYTES};
use std::{io::Read, path::Path, sync::Arc};
mod dirt;
pub(crate) use dirt::SceneDirt;
pub(super) use dirt::{read_mask, read_mask_pixels};

#[derive(Clone, Debug, Default)]
pub(crate) struct SceneLut {
    pub(crate) selected: Option<GesRef>,
    pub(crate) table: Option<Arc<CubeLut>>,
    pub(crate) error: Option<String>,
}

pub(super) fn read_cube(
    root: &Path,
    rel: &str,
    uid: u64,
    registry: &AssetRegistry,
) -> Result<CubeLut, String> {
    let rel = crate::scene::cube_rel(rel).ok_or("Нужен файл .cube внутри каталога assets")?;
    let bytes = read_asset(
        root,
        &rel,
        uid,
        registry,
        asset_ids::MetaKind::ColorLut,
        MAX_CUBE_BYTES,
    )?;
    CubeLut::parse(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)
}

/// The source bytes for one selected scene-owned asset. Never opens material runtime caches.
fn read_asset(
    root: &Path,
    rel: &str,
    uid: u64,
    registry: &AssetRegistry,
    kind: asset_ids::MetaKind,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let relative = Path::new(rel);
    // Packaged Player and mounted projects resolve the selected table in the same asset tree as scenes.
    let mounts = (root == Path::new(asset_ids::ASSETS_ROOT))
        .then(crate::asset_mounts::active)
        .flatten();
    let file = mounts
        .as_ref()
        .and_then(|m| m.resolve_rel(rel))
        .unwrap_or_else(|| root.join(relative));
    let trusted_root = mounts
        .as_ref()
        .and_then(|m| {
            m.mods()
                .iter()
                .find(|mount| file.starts_with(&mount.root))
                .map(|m| m.root.as_path())
                .or(Some(m.base()))
        })
        .unwrap_or(root);
    // Never follow a project path outside the approved assets tree.
    let actual = file.canonicalize().map_err(|e| format!("{rel}: {e}"))?;
    let trusted = trusted_root.canonicalize().map_err(|e| e.to_string())?;
    if !actual.starts_with(&trusted) {
        return Err("Путь указывает за пределы assets".into());
    }
    // A replacement may occupy an old path between watcher event and registry rescan.
    if uid != 0 {
        let meta = asset_ids::meta_path_of(&actual);
        let id = match meta.symlink_metadata() {
            Ok(_) => {
                let meta = meta.canonicalize().map_err(|e| e.to_string())?;
                if !meta.starts_with(&trusted) || !meta.is_file() {
                    return Err("Метафайл находится вне assets или не является файлом".into());
                }
                #[derive(serde::Deserialize)]
                struct Identity {
                    uid: u64,
                    kind: Option<asset_ids::MetaKind>,
                }
                // Only two scalar fields are needed; never allocate a large sidecar for a mask.
                let bytes = read_bounded(&meta, 1024 * 1024)?;
                let record: Identity =
                    serde_yaml_ng::from_slice(&bytes).map_err(|e| e.to_string())?;
                (record.kind == Some(kind)).then_some(record.uid)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => registry.packaged_uid_of(rel),
            Err(e) => return Err(format!("{rel}.meta: {e}")),
        };
        if id != Some(uid) {
            return Err(format!("Не найден исходный UID ассета: {uid}"));
        }
    }
    read_bounded(&actual, max_bytes)
}

fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > max_bytes as u64 {
        return Err("Файл больше допустимого размера".into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max_bytes {
        return Err("Файл больше допустимого размера".into());
    }
    Ok(bytes)
}

impl World {
    pub(crate) fn advanced_post_state(&self) -> AdvancedPost {
        AdvancedPost {
            motion_blur: self.post.motion_blur,
            local_exposure: self.post.local_exposure,
            bokeh_dof: self.post.bokeh_dof,
            lut3d: self.post.lut3d,
            lut_asset: self.scene_lut.selected.clone(),
            lens_dirt: self.post.lens_dirt,
            dirt_mask: self.scene_dirt.selected.clone(),
            lens_distortion: self.post.lens_distortion,
            kuwahara: self.post.kuwahara,
            anamorphic_streaks: self.post.anamorphic_streaks,
            sharpen_deblur: self.post.sharpen_deblur,
        }
    }
    pub(crate) fn apply_advanced_post(&mut self, state: &AdvancedPost) {
        let dirt_changed = self.scene_dirt.selected != state.dirt_mask
            || self.post.lens_dirt.enabled != state.lens_dirt.enabled;
        self.post.lens_dirt = state.lens_dirt;
        self.post.lens_distortion = state.lens_distortion;
        self.post.kuwahara = state.kuwahara;
        self.post.anamorphic_streaks = state.anamorphic_streaks;
        self.post.sharpen_deblur = state.sharpen_deblur;
        if dirt_changed {
            self.scene_dirt.selected.clone_from(&state.dirt_mask);
            self.reload_scene_dirt_in(Path::new(asset_ids::ASSETS_ROOT));
        }
        self.post.motion_blur = state.motion_blur;
        self.post.bokeh_dof = state.bokeh_dof;
        self.post.local_exposure = state.local_exposure;
        self.post.lut3d = state.lut3d;
        if dirt_changed {
            self.sync_local_post_inputs();
        }
        if self.scene_lut.selected != state.lut_asset {
            self.scene_lut.selected.clone_from(&state.lut_asset);
            self.reload_scene_lut();
        }
    }
    pub(crate) fn reload_scene_lut(&mut self) {
        self.reload_scene_lut_in(Path::new(asset_ids::ASSETS_ROOT));
    }
    pub(crate) fn reload_scene_lut_in(&mut self, root: &Path) {
        let Some(asset) = &mut self.scene_lut.selected else {
            self.scene_lut = SceneLut::default();
            return;
        };
        let authored = asset.path.strip_prefix("assets/").unwrap_or(&asset.path);
        let rel = self
            .assets
            .path_of(asset.uid)
            .unwrap_or(authored)
            .to_owned();
        if asset.uid == 0 {
            asset.uid = self.assets.uid_of(&rel).unwrap_or_default();
        }
        asset.path = rel.clone();
        let result = read_cube(root, &rel, asset.uid, &self.assets);
        match result {
            Ok(table) => {
                self.scene_lut.table = Some(Arc::new(table));
                self.scene_lut.error = None;
            }
            Err(error) => {
                self.scene_lut.table = None;
                log::warn!("3D LUT «{rel}»: {error}");
                self.scene_lut.error = Some(error);
            }
        }
    }
    pub(crate) fn reload_selected_lut_if_changed(&mut self, root: &Path, rel: &str) {
        self.sync_local_post_inputs_in(root, Some(rel));
        if self.scene_lut.selected.as_ref().is_some_and(|s| {
            s.path.eq_ignore_ascii_case(rel)
                || self
                    .assets
                    .path_of(s.uid)
                    .is_some_and(|p| p.eq_ignore_ascii_case(rel))
        }) {
            self.reload_scene_lut_in(root);
        }
    }
}
