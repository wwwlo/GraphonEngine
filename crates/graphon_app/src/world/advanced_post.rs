//! Load selected LUTs on scene/asset events; render extraction only clones an Arc.
use super::World;
use crate::{
    asset_ids::{self, AssetRegistry},
    scene::{AdvancedPost, GesRef},
};
use graphon_render::lut3d::{CubeLut, MAX_CUBE_BYTES};
use std::{io::Read, path::Path, sync::Arc};

#[derive(Clone, Debug, Default)]
pub(crate) struct SceneLut {
    pub(crate) selected: Option<GesRef>,
    pub(crate) table: Option<Arc<CubeLut>>,
    pub(crate) error: Option<String>,
}

fn read_cube(
    root: &Path,
    rel: &str,
    uid: u64,
    registry: &AssetRegistry,
) -> Result<CubeLut, String> {
    let validated = crate::scene::cube_rel(rel).ok_or("Нужен файл .cube внутри каталога assets")?;
    let rel = validated.as_str();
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
    if !actual.starts_with(trusted_root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("Путь LUT указывает за пределы assets".into());
    }
    // A replacement may occupy an old path between watcher event and registry rescan.
    if uid != 0 {
        let disk_id = asset_ids::read_meta(&actual)
            .filter(|m| m.kind == Some(asset_ids::MetaKind::ColorLut))
            .map(|m| m.uid);
        // Only packaged, mounted projects may supply their identity from uids.map without sidecars.
        let id = disk_id.or_else(|| {
            (mounts.is_some() && !asset_ids::meta_path_of(&actual).exists())
                .then(|| registry.uid_of(rel))
                .flatten()
        });
        if id != Some(uid) {
            return Err(format!("Не найден исходный UID LUT: {uid}"));
        }
    }
    let file = std::fs::File::open(&actual).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > MAX_CUBE_BYTES as u64 {
        return Err("3D LUT больше допустимого размера".into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_CUBE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_CUBE_BYTES {
        return Err("3D LUT больше допустимого размера".into());
    }
    CubeLut::parse(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)
}

impl World {
    pub(crate) fn advanced_post_state(&self) -> AdvancedPost {
        AdvancedPost {
            motion_blur: self.post.motion_blur,
            local_exposure: self.post.local_exposure,
            bokeh_dof: self.post.bokeh_dof,
            lut3d: self.post.lut3d,
            lut_asset: self.scene_lut.selected.clone(),
        }
    }
    pub(crate) fn apply_advanced_post(&mut self, state: &AdvancedPost) {
        self.post.motion_blur = state.motion_blur;
        self.post.bokeh_dof = state.bokeh_dof;
        self.post.local_exposure = state.local_exposure;
        self.post.lut3d = state.lut3d;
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
