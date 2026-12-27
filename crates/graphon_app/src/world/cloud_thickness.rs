//! Scene-owned authored cloud map; render extraction only clones the active pixel Arc.
use super::{advanced_post::read_mask_pixels, SkyMode, World};
use crate::{asset_ids, scene::GesRef};
use graphon_render::{atmosphere::CloudMode, snapshot::FogNoiseSnapshot};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

#[derive(Clone, Default)]
pub(crate) struct CloudThicknessMap {
    pub(crate) selected: Option<GesRef>,
    pixels: Option<FogNoiseSnapshot>,
    pub(crate) error: Option<String>,
    /// Includes failed attempts: changing a slider must not retry a broken file.
    attempted: bool,
}

impl World {
    fn cloud_thickness_enabled(&self) -> bool {
        let c = self.atmosphere.resolved().clouds;
        self.sky_mode() == SkyMode::Atmosphere
            && c.mode != CloudMode::Off
            && c.coverage > 0.
            && c.density > 0.
    }

    pub(super) fn cloud_thickness_snapshot(&self) -> Option<FogNoiseSnapshot> {
        if self.cloud_thickness_enabled() {
            self.cloud_thickness.pixels.clone()
        } else {
            None
        }
    }

    pub(crate) fn set_cloud_thickness(&mut self, asset: Option<GesRef>) {
        self.cloud_thickness.selected = asset;
        self.reload_cloud_thickness_in(Path::new(asset_ids::ASSETS_ROOT));
    }

    pub(crate) fn sync_cloud_thickness(&mut self) {
        self.sync_cloud_thickness_in(Path::new(asset_ids::ASSETS_ROOT));
    }

    pub(crate) fn sync_cloud_thickness_in(&mut self, root: &Path) {
        let active = self.cloud_thickness_enabled() && self.cloud_thickness.selected.is_some();
        if self.cloud_thickness.attempted != active {
            self.reload_cloud_thickness_in(root);
        }
    }

    pub(crate) fn reload_cloud_thickness_if_changed(&mut self, root: &Path, rel: &str) {
        if self.cloud_thickness.selected.as_ref().is_some_and(|s| {
            s.path.eq_ignore_ascii_case(rel)
                || self
                    .assets
                    .path_of(s.uid)
                    .is_some_and(|p| p.eq_ignore_ascii_case(rel))
        }) {
            self.reload_cloud_thickness_in(root);
        }
    }

    pub(crate) fn reload_cloud_thickness_in(&mut self, root: &Path) {
        let enabled = self.cloud_thickness_enabled();
        let state = &mut self.cloud_thickness;
        state.pixels = None;
        state.error = None;
        state.attempted = enabled && state.selected.is_some();
        let Some(asset) = &mut state.selected else {
            return;
        };
        asset.refresh_asset_identity(&self.assets);
        if !enabled {
            return;
        }
        match read_mask_pixels(root, &asset.path, asset.uid, &self.assets) {
            Ok((width, height, gray)) => {
                let mut hash = DefaultHasher::new();
                (width, height, &gray).hash(&mut hash);
                state.pixels = Some(FogNoiseSnapshot {
                    key: hash.finish().max(1),
                    width,
                    height,
                    gray8: std::sync::Arc::new(gray),
                });
            }
            Err(error) => {
                log::warn!("Маска толщины облаков «{}»: {error}", asset.path);
                state.error = Some(error);
            }
        }
    }
}
