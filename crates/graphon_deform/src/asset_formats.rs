//! Versioned disk documents for reusable deformable assets.
//! JSON is deliberately explicit and deterministic (no opaque GPU pointers).
use crate::{material::DeformableMaterial, mesh::DeformableMesh, topology::DeformableTopology};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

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
        if self.path.is_empty()
            || path.is_absolute()
            || self.path.split(['/', '\\']).any(|segment| segment == "..")
            || path.extension().and_then(|v| v.to_str()) != Some(extension)
        {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<AssetLink>,
}
impl DeformableAssetFile {
    pub fn validate(&self) -> Result<(), String> {
        check_version(self.version)?;
        self.mesh.validate().map_err(str::to_string)?;
        if let Some(material) = &self.material {
            material.validate("gdfm")?;
        }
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
        write(
            path,
            &Self {
                version: ASSET_VERSION,
                ..self.clone()
            },
        )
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
        write(
            path,
            &Self {
                version: ASSET_VERSION,
                ..self.clone()
            },
        )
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
            || self
                .min
                .iter()
                .chain(self.max.iter())
                .any(|x| !x.is_finite())
            || (0..3).any(|axis| self.max[axis] <= self.min[axis])
        {
            return Err("invalid baked SDF collider".into());
        }
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        check_ext(path, "gsdf")?;
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Legacy JSON .gsdf is supported for migration. New files are compact
        // little-endian binary: GSDF, version, N, signed_u32, min/max, RGBA16F.
        let mut file = if bytes.starts_with(b"{") {
            serde_json::from_slice::<Self>(&bytes).map_err(|e| e.to_string())?
        } else if bytes.starts_with(b"GSDB") {
            crate::gsdf_sparse::decode(&bytes)?
        } else {
            if bytes.len() < 40 || &bytes[..4] != b"GSDF" {
                return Err("invalid GSDF file header".into());
            }
            let word =
                |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            let version = word(4);
            check_version(version)?;
            let resolution = word(8);
            let signed = match word(12) {
                0 => false,
                1 => true,
                _ => return Err("invalid SDF sign flag".into()),
            };
            let min = [
                f32::from_bits(word(16)),
                f32::from_bits(word(20)),
                f32::from_bits(word(24)),
            ];
            let max = [
                f32::from_bits(word(28)),
                f32::from_bits(word(32)),
                f32::from_bits(word(36)),
            ];
            if ![32, 64, 128, 256].contains(&resolution) {
                return Err("unsupported SDF resolution".into());
            }
            let expected =
                40usize + resolution as usize * resolution as usize * resolution as usize * 8;
            if bytes.len() != expected {
                return Err("truncated or oversized SDF payload".into());
            }
            let texels = bytes[40..]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            Self {
                version,
                resolution,
                min,
                max,
                signed,
                texels,
            }
        };
        file.validate()?;
        file.version = ASSET_VERSION;
        Ok(file)
    }
    /// Save a narrow-band sparse-brick GSDB payload inside a .gsdf asset.
    /// Existing dense consumers transparently expand it on load.
    /// Surface-band texels stay exact; distances beyond the band are clipped.
    pub fn save_sparse(&self, path: &Path, band: f32) -> Result<(), String> {
        check_ext(path, "gsdf")?;
        let payload = crate::gsdf_sparse::encode(self, band)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(path, payload).map_err(|e| e.to_string())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        check_ext(path, "gsdf")?;
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut bytes = Vec::with_capacity(40 + self.texels.len() * 2);
        bytes.extend_from_slice(b"GSDF");
        bytes.extend_from_slice(&ASSET_VERSION.to_le_bytes());
        bytes.extend_from_slice(&self.resolution.to_le_bytes());
        bytes.extend_from_slice(&(self.signed as u32).to_le_bytes());
        for v in self.min.into_iter().chain(self.max) {
            bytes.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        for word in &self.texels {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
    }
}
fn check_version(version: u32) -> Result<(), String> {
    if version > ASSET_VERSION {
        return Err(format!(
            "unsupported future deformable format version {version}"
        ));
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
