//! Tiny-NeDO V3 weight format, pinned to upstream d191873e9884e951caafde9fc64914d63d9a00c0.
//! Binary files stay external to the executable, under the upstream Apache-2.0 notices.
use half::f16;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};
use thiserror::Error;

pub const V2_FP16: &str = "vendor/tinynedo/weights/tiny_nedo_v2_w32.f16.bin";
pub const V2_FP32: &str = "vendor/tinynedo/weights/tiny_nedo_v2_w32.f32.bin";
pub const V3_FP16: &str = "vendor/tinynedo/weights/tiny_nedo_v3_w32.f16.bin";
pub const V3_FP32: &str = "vendor/tinynedo/weights/tiny_nedo_v3_w32.f32.bin";
pub const V3_MANIFEST: &str = "vendor/tinynedo/weights/tiny_nedo_v3_w32.manifest.json";
pub const V3_ELEMENTS: usize = 13_384;
pub const V3_FP16_BYTES: usize = V3_ELEMENTS * 2;
pub const V3_FP32_BYTES: usize = V3_ELEMENTS * 4;
pub const V3_FORMAT: &str = "tiny-nedo-v3-3level-vcycle";
pub const V3_REVISION: &str = "d191873e9884e951caafde9fc64914d63d9a00c0";
pub const V3_FP16_SHA256: &str = "d700d18e84e3bcfa5d6d875dee2042414ba02f8734d7bcb8e3e0b428b81731a6";
pub const V3_FP32_SHA256: &str = "72b518e2f42c788a4bb2090f354611052b607dc972e4bbea0f942b801737a9b1";

const TENSORS: &[(&str, usize, usize, &[usize])] = &[
    ("w1", 0, 384, &[12, 32]),
    ("b1", 384, 32, &[32]),
    ("w2", 416, 1024, &[32, 32]),
    ("b2", 1440, 32, &[32]),
    ("gamma1", 1472, 32, &[32]),
    ("beta1", 1504, 32, &[32]),
    ("proj_w", 1536, 1024, &[32, 32]),
    ("proj_b", 2560, 32, &[32]),
    ("w3", 2592, 2048, &[32, 64]),
    ("b3", 4640, 64, &[64]),
    ("w4", 4704, 2048, &[64, 32]),
    ("b4", 6752, 32, &[32]),
    ("d1_w", 6784, 1024, &[32, 32]),
    ("d1_b", 7808, 32, &[32]),
    ("d2_w", 7840, 128, &[32, 4]),
    ("d2_b", 7968, 4, &[4]),
    ("s1_w", 7972, 1024, &[32, 32]),
    ("s1_b", 8996, 32, &[32]),
    ("s2_w", 9028, 128, &[32, 4]),
    ("s2_b", 9156, 4, &[4]),
    ("wc1_w", 9160, 1024, &[32, 32]),
    ("wc1_b", 10184, 32, &[32]),
    ("wc2_w", 10216, 1024, &[32, 32]),
    ("wc2_b", 11240, 32, &[32]),
    ("ws1_w", 11272, 1024, &[32, 32]),
    ("ws1_b", 12296, 32, &[32]),
    ("ws2_w", 12328, 1024, &[32, 32]),
    ("ws2_b", 13352, 32, &[32]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WeightPrecision {
    Fp16,
    Fp32,
}
impl WeightPrecision {
    pub fn byte_len(self) -> usize {
        match self {
            Self::Fp16 => V3_FP16_BYTES,
            Self::Fp32 => V3_FP32_BYTES,
        }
    }
    fn pinned_hash(self) -> &'static str {
        match self {
            Self::Fp16 => V3_FP16_SHA256,
            Self::Fp32 => V3_FP32_SHA256,
        }
    }
    pub fn for_device(shader_f16: bool) -> Self {
        if shader_f16 {
            Self::Fp16
        } else {
            Self::Fp32
        }
    }
}

#[derive(Debug, Error)]
pub enum WeightError {
    #[error("weight I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported or incompatible manifest: {0}")]
    Manifest(&'static str),
    #[error("incorrect byte length: expected {expected}, got {actual}")]
    Size { expected: usize, actual: usize },
    #[error("weight SHA-256 mismatch")]
    Checksum,
    #[error("nonfinite or unrepresentable weight")]
    NonFinite,
    #[error("GPU weight buffer: {0}")]
    Gpu(&'static str),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TensorManifest {
    pub offset: usize,
    pub length: usize,
    pub shape: Vec<usize>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightManifest {
    pub format: String,
    pub width: usize,
    pub mlp_mult: usize,
    pub depth: usize,
    pub initial_scale: f64,
    pub norm_eps: f64,
    pub tensors: BTreeMap<String, TensorManifest>,
    pub total_elements: usize,
    pub f32_bytes: usize,
    pub f16_bytes: usize,
}
impl WeightManifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, WeightError> {
        let manifest: Self = serde_json::from_slice(bytes)?;
        manifest.validate()?;
        Ok(manifest)
    }
    pub fn validate(&self) -> Result<(), WeightError> {
        if self.format != V3_FORMAT
            || self.width != 32
            || self.mlp_mult != 2
            || self.depth != 1
            || self.initial_scale != 0.0001
            || self.norm_eps != 1e-5
        {
            return Err(WeightError::Manifest("model version or architecture"));
        }
        if self.total_elements != V3_ELEMENTS
            || self.f16_bytes != V3_FP16_BYTES
            || self.f32_bytes != V3_FP32_BYTES
            || self.tensors.len() != TENSORS.len()
        {
            return Err(WeightError::Manifest("parameter count or byte size"));
        }
        for &(name, offset, length, shape) in TENSORS {
            let t = self
                .tensors
                .get(name)
                .ok_or(WeightError::Manifest("missing tensor"))?;
            if t.offset != offset || t.length != length || t.shape != shape {
                return Err(WeightError::Manifest("tensor offset, length or shape"));
            }
        }
        Ok(())
    }
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn read_exact_file(path: &Path, expected: usize) -> Result<Vec<u8>, WeightError> {
    let mut bytes = Vec::with_capacity(expected);
    File::open(path)?
        .take(expected as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != expected {
        return Err(WeightError::Size {
            expected,
            actual: bytes.len(),
        });
    }
    Ok(bytes)
}

fn check_values(bytes: &[u8], precision: WeightPrecision) -> Result<(), WeightError> {
    let finite = match precision {
        WeightPrecision::Fp16 => bytes
            .chunks_exact(2)
            .all(|b| f16::from_bits(u16::from_le_bytes([b[0], b[1]])).is_finite()),
        WeightPrecision::Fp32 => bytes
            .chunks_exact(4)
            .all(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_finite()),
    };
    if finite {
        Ok(())
    } else {
        Err(WeightError::NonFinite)
    }
}

pub fn convert_weights(
    bytes: &[u8],
    from: WeightPrecision,
    to: WeightPrecision,
) -> Result<Vec<u8>, WeightError> {
    if bytes.len() != from.byte_len() {
        return Err(WeightError::Size {
            expected: from.byte_len(),
            actual: bytes.len(),
        });
    }
    check_values(bytes, from)?;
    if from == to {
        return Ok(bytes.to_vec());
    }
    let mut result = Vec::with_capacity(to.byte_len());
    match from {
        WeightPrecision::Fp16 => {
            for b in bytes.chunks_exact(2) {
                let v = f16::from_bits(u16::from_le_bytes([b[0], b[1]])).to_f32();
                result.extend_from_slice(&v.to_le_bytes());
            }
        }
        WeightPrecision::Fp32 => {
            for b in bytes.chunks_exact(4) {
                let v = f16::from_f32(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                if !v.is_finite() {
                    return Err(WeightError::NonFinite);
                }
                result.extend_from_slice(&v.to_bits().to_le_bytes());
            }
        }
    }
    Ok(result)
}

/// Validated pinned model data. Only the original files may establish model identity.
#[derive(Debug)]
pub struct ModelWeights {
    manifest: WeightManifest,
    precision: WeightPrecision,
    bytes: Vec<u8>,
    source_precision: WeightPrecision,
}
impl ModelWeights {
    pub fn from_bytes(
        manifest: &[u8],
        bytes: Vec<u8>,
        precision: WeightPrecision,
    ) -> Result<Self, WeightError> {
        let manifest = WeightManifest::parse(manifest)?;
        if bytes.len() != precision.byte_len() {
            return Err(WeightError::Size {
                expected: precision.byte_len(),
                actual: bytes.len(),
            });
        }
        if format!("{:x}", Sha256::digest(&bytes)) != precision.pinned_hash() {
            return Err(WeightError::Checksum);
        }
        check_values(&bytes, precision)?;
        Ok(Self {
            manifest,
            precision,
            bytes,
            source_precision: precision,
        })
    }
    /// Prefer the requested original precision; convert only if that file is absent.
    /// Corruption or permission errors never silently trigger fallback.
    pub fn load(root: &Path, precision: WeightPrecision) -> Result<Self, WeightError> {
        let mut manifest = Vec::new();
        File::open(root.join(V3_MANIFEST))?
            .take(64 * 1024 + 1)
            .read_to_end(&mut manifest)?;
        if manifest.len() > 64 * 1024 {
            return Err(WeightError::Manifest("manifest too large"));
        }
        let path = |p| {
            root.join(match p {
                WeightPrecision::Fp16 => V3_FP16,
                WeightPrecision::Fp32 => V3_FP32,
            })
        };
        match read_exact_file(&path(precision), precision.byte_len()) {
            Ok(bytes) => Self::from_bytes(&manifest, bytes, precision),
            Err(WeightError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                let other = match precision {
                    WeightPrecision::Fp16 => WeightPrecision::Fp32,
                    WeightPrecision::Fp32 => WeightPrecision::Fp16,
                };
                Self::from_bytes(
                    &manifest,
                    read_exact_file(&path(other), other.byte_len())?,
                    other,
                )?
                .into_precision(precision)
            }
            Err(e) => Err(e),
        }
    }
    pub fn into_precision(mut self, to: WeightPrecision) -> Result<Self, WeightError> {
        if self.precision != to {
            self.bytes = convert_weights(&self.bytes, self.precision, to)?;
            self.precision = to;
        }
        Ok(self)
    }
    pub fn manifest(&self) -> &WeightManifest {
        &self.manifest
    }
    pub fn precision(&self) -> WeightPrecision {
        self.precision
    }
    pub fn source_precision(&self) -> WeightPrecision {
        self.source_precision
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn checksum(&self) -> [u8; 32] {
        sha256(&self.bytes)
    }
}
