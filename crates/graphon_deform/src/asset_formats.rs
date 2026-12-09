//! Versioned disk documents for reusable deformable assets.
//! JSON is deliberately explicit and deterministic (no opaque GPU pointers).
use std::{fs, path::Path};
use serde::{Serialize, Deserialize};
use crate::{mesh::DeformableMesh, topology::DeformableTopology, material::DeformableMaterial};

pub const ASSET_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetLink {
    pub uid: u64,
    pub path: String,
}
impl AssetLink {
    pub fn validate(&self, extension: &str) -> Result<(), String> {
        let path = Path::new(&self.path);
        if self.path.is_empty() || path.is_absolute()
            || self.path.split(['/', '\\']).any(|segment| segment == "..")
            || path.extension().and_then(|v| v.to_str()) != Some(extension) {
            return Err(format!("invalid .{extension} asset reference"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeformableAssetFile {
    #[serde(default)]
    pub version: u32,
    pub mesh: DeformableMesh,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub material: Option<AssetLink>,
}
impl DeformableAssetFile {
    pub fn validate(&self) -> Result<(), String> {
        check_version(self.version)?;
        self.mesh.validate().map_err(str::to_string)?;
        if let Some(material) = &self.material { material.validate("gdfm")?; }
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        check_ext(path, "gdf")?;
        let mut file: Self = read(path)?;
        file.validate()?;
        file.version = ASSET_VERSION;
        Ok(file)
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        check_ext(path, "gdf")?;
        self.validate()?;
        write(path, &Self { version: ASSET_VERSION, ..self.clone() })
    }
    pub fn kind(&self) -> &'static str {
        match &self.mesh.topology {
            DeformableTopology::Triangles(_) => "cloth",
            DeformableTopology::Tetrahedra(_) => "soft_body",
            DeformableTopology::Segments(_) => "rods",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeformableMaterialFile {
    #[serde(default)]
    pub version: u32,
    pub material: DeformableMaterial,
}
impl DeformableMaterialFile {
    pub fn validate(&self) -> Result<(), String> {
        check_version(self.version)?;
        self.material.validate().map_err(str::to_string)
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        check_ext(path, "gdfm")?;
        let mut file: Self = read(path)?;
        file.validate()?;
        file.version = ASSET_VERSION;
        Ok(file)
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        check_ext(path, "gdfm")?;
        self.validate()?;
        write(path, &Self { version: ASSET_VERSION, ..self.clone() })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BakedSdfFile {
    #[serde(default)]
    pub version: u32,
    /// 32, 64, 128 or 256 voxels per axis, RGBA16F (four u16 words per voxel).
    pub resolution: u32,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub signed: bool,
    pub texels: Vec<u16>,
}
impl BakedSdfFile {
    pub fn validate(&self) -> Result<(), String> {
        check_version(self.version)?;
        if ![32, 64, 128, 256].contains(&self.resolution)
            || self.texels.len() != (self.resolution as usize).pow(3) * 4
            || self.min.iter().chain(self.max.iter()).any(|x| !x.is_finite())
            || (0..3).any(|axis| self.max[axis] <= self.min[axis]) {
            return Err("invalid baked SDF collider".into());
        }
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        check_ext(path, "gsdf")?;
        let mut file: Self = read(path)?;
        file.validate()?;
        file.version = ASSET_VERSION;
        Ok(file)
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        check_ext(path, "gsdf")?;
        self.validate()?;
        write(path, &Self { version: ASSET_VERSION, ..self.clone() })
    }
}
fn check_version(version: u32) -> Result<(), String> {
    if version > ASSET_VERSION {
        return Err(format!("unsupported future deformable format version {version}"));
    }
    Ok(())
}
fn check_ext(path: &Path, extension: &str) -> Result<(), String> {
    if path.extension().and_then(|e| e.to_str()) != Some(extension) {
        return Err(format!("expected .{extension} extension"));
    }
    Ok(())
}
fn read<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))
}
fn write<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let source = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, source).map_err(|e| format!("{}: {e}", path.display()))
}
