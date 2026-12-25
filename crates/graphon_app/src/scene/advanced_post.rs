//! Optional, scene-owned post controls. Legacy scenes neither enable the effects nor acquire new YAML.
use super::GesRef;
use crate::asset_ids::AssetRegistry;
use graphon_render::{
    AnamorphicStreaksSettings, BokehDofSettings, LensDirtSettings, LensDistortionSettings,
    LocalExposureSettings, Lut3dSettings, MotionBlurSettings, SharpenDeblurSettings,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedPost {
    #[serde(skip_serializing_if = "is_default")]
    pub motion_blur: MotionBlurSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub bokeh_dof: BokehDofSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub local_exposure: LocalExposureSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub lut3d: Lut3dSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lut_asset: Option<GesRef>,
    #[serde(skip_serializing_if = "is_default")]
    pub lens_dirt: LensDirtSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirt_mask: Option<GesRef>,
    #[serde(skip_serializing_if = "is_default")]
    pub lens_distortion: LensDistortionSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub kuwahara: graphon_render::KuwaharaSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub anamorphic_streaks: AnamorphicStreaksSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub sharpen_deblur: SharpenDeblurSettings,
}
pub(super) fn is_default<T: Default + PartialEq>(settings: &T) -> bool {
    settings == &T::default()
}

/// Shared parser for references in both the build plan and the runtime.
pub(crate) fn cube_rel(path: &str) -> Option<String> {
    let rel = crate::asset_mounts::normalize_rel(path)?;
    let path = std::path::Path::new(&rel);
    (!rel.contains(':') && path.extension()?.to_str()?.eq_ignore_ascii_case("cube")).then_some(rel)
}
pub(crate) fn cube_dependency(root: &std::path::Path, path: &str) -> Option<String> {
    checked_dependency(root, cube_rel(path)?)
}
pub(crate) fn dirt_rel(path: &str) -> Option<String> {
    let rel = crate::asset_mounts::normalize_rel(path)?;
    let ext = std::path::Path::new(&rel).extension()?.to_str()?;
    (!rel.contains(':')
        && ["png", "jpg", "jpeg"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e)))
    .then_some(rel)
}
pub(crate) fn dirt_dependency(root: &std::path::Path, path: &str) -> Option<String> {
    checked_dependency(root, dirt_rel(path)?)
}
fn checked_dependency(root: &std::path::Path, rel: String) -> Option<String> {
    let file = root.join(&rel);
    if file.exists()
        && !file
            .canonicalize()
            .ok()?
            .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    Some(rel)
}

impl AdvancedPost {
    /// A known UID always wins, including after a rename. Never silently adopt another UID.
    pub(crate) fn resolve_refs(&self, registry: Option<&AssetRegistry>) -> Self {
        let mut state = self.clone();
        let Some(reg) = registry else { return state };
        for asset in [&mut state.lut_asset, &mut state.dirt_mask]
            .into_iter()
            .flatten()
        {
            if asset.uid != 0 {
                if let Some(path) = reg.path_of(asset.uid) {
                    asset.path = path.into();
                }
            } else {
                let rel = asset.path.strip_prefix("assets/").unwrap_or(&asset.path);
                if let Some(uid) = reg.uid_of(rel) {
                    asset.uid = uid;
                    asset.path = rel.into();
                }
            }
        }
        state
    }
}
