//! Spatial material inputs. An absent field inherits; an explicit default grades with identity
//! or uses the procedural dirt mask. References retain UID and path for recovery/hot replacement.
use super::{CameraPostEntry, GesRef};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalDefault {
    Default,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LocalPostInput {
    Default(LocalDefault),
    Asset(GesRef),
}

impl LocalPostInput {
    pub fn asset(&self) -> Option<&GesRef> {
        match self {
            Self::Asset(asset) => Some(asset),
            Self::Default(_) => None,
        }
    }
    pub fn asset_mut(&mut self) -> Option<&mut GesRef> {
        match self {
            Self::Asset(asset) => Some(asset),
            Self::Default(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalPostResources {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lut_asset: Option<LocalPostInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirt_mask: Option<LocalPostInput>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub post_stack: Vec<CameraPostEntry>,
}

impl LocalPostResources {
    pub(crate) fn resolve_refs(&mut self, reg: Option<&crate::asset_ids::AssetRegistry>) {
        let Some(reg) = reg else { return };
        for r in [&mut self.lut_asset, &mut self.dirt_mask]
            .into_iter()
            .flatten()
            .filter_map(LocalPostInput::asset_mut)
            .chain(self.post_stack.iter_mut().map(|e| &mut e.graph))
        {
            if r.uid != 0 {
                if let Some(rel) = reg.path_of(r.uid) {
                    r.path = rel.to_owned();
                }
            } else {
                let rel = r.path.strip_prefix("assets/").unwrap_or(&r.path);
                if let Some(uid) = reg.uid_of(rel) {
                    r.uid = uid;
                    r.path = rel.to_owned();
                }
            }
        }
    }
}
