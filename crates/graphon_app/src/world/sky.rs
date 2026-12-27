//! A scene remembers both authored references, but resolves only the selected source.
//! A missing resource is an explicit black HDRI/Graph, never the previous sky.

use super::{graphs::graph_rel_key, SkyMode, World};
use crate::scene::SceneData;
use graphon_render::snapshot::{SkyEnvSnapshot, SkySource};
use std::path::{Path, PathBuf};

#[derive(Default)]
enum ActiveSky {
    #[default]
    Procedural,
    Atmosphere,
    Hdri(Option<SkyEnvSnapshot>),
    Graph(Option<u64>),
}

#[derive(Default)]
pub(super) struct SceneSky {
    hdri_path: Option<String>,
    graph_path: Option<String>,
    active: ActiveSky,
    // Used only on structural filesystem events; extract never stats a file.
    stamp: Option<(PathBuf, std::time::SystemTime, u64)>,
}

impl World {
    pub fn sky_mode(&self) -> SkyMode {
        match self.sky.active {
            ActiveSky::Procedural => SkyMode::Procedural,
            ActiveSky::Atmosphere => SkyMode::Atmosphere,
            ActiveSky::Hdri(_) => SkyMode::Hdri,
            ActiveSky::Graph(_) => SkyMode::Graph,
        }
    }

    pub fn sky_hdri_path(&self) -> Option<&str> {
        self.sky.hdri_path.as_deref()
    }

    pub fn sky_graph_path(&self) -> Option<&str> {
        self.sky.graph_path.as_deref()
    }

    fn selected_sky_path(&self) -> Option<&str> {
        match self.sky_mode() {
            SkyMode::Atmosphere | SkyMode::Procedural => None,
            SkyMode::Hdri => self.sky_hdri_path(),
            SkyMode::Graph => self.sky_graph_path(),
        }
    }

    /// The inspector can display a broken selection without extracting or loading its graph.
    pub(crate) fn selected_sky_unavailable(&self) -> bool {
        self.selected_sky_path().is_some()
            && match &self.sky.active {
                ActiveSky::Procedural | ActiveSky::Atmosphere => false,
                ActiveSky::Hdri(pixels) => pixels.is_none(),
                ActiveSky::Graph(uid) => !uid.is_some_and(|id| self.is_sky_graph(id)),
            }
    }

    fn is_sky_graph(&self, id: u64) -> bool {
        self.shader_graphs
            .get(&id)
            .is_some_and(|g| g.kind == graphon_render::SgKind::Sky)
    }

    pub fn sky_source(&self) -> SkySource {
        match &self.sky.active {
            ActiveSky::Procedural => SkySource::Procedural,
            ActiveSky::Atmosphere => SkySource::Atmosphere(self.atmosphere.validated()),
            ActiveSky::Hdri(asset) => SkySource::Hdri(asset.clone()),
            ActiveSky::Graph(uid) => {
                SkySource::Graph(uid.filter(|id| self.is_sky_graph(*id)).and_then(|id| {
                    self.sg_frame_entries(std::iter::once((id, Default::default())))
                        .pop()
                }))
            }
        }
    }

    pub fn set_sky_mode(&mut self, mode: SkyMode) -> Result<(), String> {
        if self.sky_mode() == mode {
            return Ok(());
        }
        self.activate_sky(mode, Path::new(crate::asset_ids::ASSETS_ROOT))
    }

    pub fn select_sky_hdri(&mut self, rel: String) -> Result<(), String> {
        self.sky.hdri_path = Some(rel);
        self.activate_sky(SkyMode::Hdri, Path::new(crate::asset_ids::ASSETS_ROOT))
    }

    pub fn select_sky_graph(&mut self, rel: String) -> Result<(), String> {
        self.sky.graph_path = Some(rel);
        self.activate_sky(SkyMode::Graph, Path::new(crate::asset_ids::ASSETS_ROOT))
    }

    pub(super) fn restore_sky_selection(&mut self, scene: &SceneData) {
        self.sky.hdri_path.clone_from(&scene.sky_env_rel);
        self.sky.graph_path.clone_from(&scene.sky_graph_rel);
        if let Err(e) = self.activate_sky(scene.sky_mode, Path::new(crate::asset_ids::ASSETS_ROOT))
        {
            log::warn!("Scene sky: {e}");
        }
    }

    fn activate_sky(&mut self, mode: SkyMode, root: &Path) -> Result<(), String> {
        self.sky.active = match mode {
            SkyMode::Procedural => ActiveSky::Procedural,
            SkyMode::Atmosphere => ActiveSky::Atmosphere,
            SkyMode::Hdri => ActiveSky::Hdri(None),
            SkyMode::Graph => ActiveSky::Graph(None),
        };
        self.sync_cloud_thickness_in(root);
        self.sky.stamp = None;
        let Some(rel) = self.selected_sky_path().map(str::to_owned) else {
            return Ok(());
        };
        let path = sky_disk_path(root, &rel);
        self.sky.stamp = file_stamp(&path);
        match mode {
            SkyMode::Atmosphere | SkyMode::Procedural => {}
            SkyMode::Hdri => {
                let pixels = crate::sky_env::load_env(&path)?;
                self.sky.active = ActiveSky::Hdri(Some(SkyEnvSnapshot {
                    // Identical flat bytes in a differently shaped equirect are a new source.
                    key: image_key(pixels.key, pixels.width, pixels.height),
                    width: pixels.width,
                    height: pixels.height,
                    rgba_f16: std::sync::Arc::new(pixels.rgba_f16),
                }));
            }
            SkyMode::Graph => {
                if !path.is_file() {
                    return Err(format!("sky graph not found: {rel}"));
                }
                // Use canonical rel identity for asset reload and UID lookups.
                let uid = self.load_shader_graph_file(&rel, &path)?;
                if !self.is_sky_graph(uid) {
                    return Err(format!("Не граф класса Sky: {rel}"));
                }
                self.sky.active = ActiveSky::Graph(Some(uid));
            }
        }
        Ok(())
    }

    pub(crate) fn is_selected_sky_path(&self, rel: &str) -> bool {
        self.selected_sky_path()
            .is_some_and(|p| graph_rel_key(p).eq_ignore_ascii_case(&graph_rel_key(rel)))
    }

    pub(crate) fn reload_selected_sky(&mut self, root: &Path) -> Result<(), String> {
        self.activate_sky(self.sky_mode(), root)
    }

    pub(super) fn refresh_sky_after_rescan(&mut self, root: &Path) {
        let Some(rel) = self.selected_sky_path() else {
            return;
        };
        if file_stamp(&sky_disk_path(root, rel)) != self.sky.stamp {
            if let Err(e) = self.reload_selected_sky(root) {
                log::warn!("Scene sky: {e}");
            }
        }
    }
}

fn sky_disk_path(root: &Path, rel: &str) -> PathBuf {
    let rel = graph_rel_key(rel);
    if root == Path::new(crate::asset_ids::ASSETS_ROOT) {
        if let Some(path) = crate::asset_mounts::resolve_rel(&rel) {
            return path;
        }
    }
    root.join(rel)
}

fn image_key(pixel_hash: u64, width: u32, height: u32) -> u64 {
    let shape = (u64::from(width) << 32) | u64::from(height);
    (pixel_hash.rotate_left(17) ^ shape).max(1)
}

fn file_stamp(path: &Path) -> Option<(PathBuf, std::time::SystemTime, u64)> {
    let metadata = path.metadata().ok()?;
    Some((path.to_owned(), metadata.modified().ok()?, metadata.len()))
}
