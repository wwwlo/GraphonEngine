//! Little-endian, single-mip, x-fastest density field. No file-controlled allocation
//! until all header values and actual file length agree.
use graphon_render::snapshot::{FogFieldFormat, FogFieldSnapshot};
use std::io::{Read, Write};

const HEADER: usize = 60;
const VERSION: u16 = 1;
pub(crate) const ALGORITHM: u16 = 1;
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}
pub(super) fn payload_len(size: [u32; 3], format: FogFieldFormat) -> Result<usize, String> {
    if !size.iter().all(|n| (1..=512).contains(n)) {
        return Err("invalid density field dimensions".into());
    }
    let len = size.iter().map(|n| *n as usize).product::<usize>()
        * match format {
            FogFieldFormat::R8Unorm => 1,
            FogFieldFormat::R16Float => 2,
        };
    if len > graphon_render::resources::fog_media::MAX_FIELD_BYTES {
        return Err(format!(
            "Fog density field exceeds GPU field budget: {} bytes (max 32 MiB)",
            len
        ));
    }
    Ok(len)
}

pub(super) fn encode(
    uid: u64,
    rev: u64,
    size: [u32; 3],
    format: FogFieldFormat,
    density: &[f32],
) -> Result<FogFieldSnapshot, String> {
    let len = payload_len(size, format)?;
    if rev == 0
        || uid == 0
        || density.len() != size.iter().map(|n| *n as usize).product::<usize>()
        || !density.iter().all(|x| x.is_finite() && *x >= 0.0)
    {
        return Err("invalid fog bake result".into());
    }
    let max = density.iter().copied().fold(0f32, f32::max);
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|e| e.to_string())?;
    let scale = match format {
        FogFieldFormat::R8Unorm => {
            let scale = if max > 0.0 { max } else { 1.0 };
            bytes.extend(density.iter().map(|v| ((v / scale) * 255.0).round() as u8));
            scale
        }
        FogFieldFormat::R16Float => {
            let scale = if max > 65504.0 { max } else { 1.0 };
            for d in density {
                bytes.extend_from_slice(&half::f16::from_f32(d / scale).to_le_bytes());
            }
            scale
        }
    };
    Ok(FogFieldSnapshot {
        uid,
        revision: rev,
        size,
        format,
        scale,
        data: bytes.into(),
    })
}
pub(super) fn write_field(w: &mut impl Write, f: &FogFieldSnapshot) -> Result<(), String> {
    let mut h = Vec::with_capacity(HEADER);
    h.extend_from_slice(b"GFOG");
    h.extend_from_slice(&VERSION.to_le_bytes());
    h.extend_from_slice(&ALGORITHM.to_le_bytes());
    h.extend_from_slice(
        &(match f.format {
            FogFieldFormat::R8Unorm => 1u32,
            FogFieldFormat::R16Float => 2,
        })
        .to_le_bytes(),
    );
    for x in f.size {
        h.extend_from_slice(&x.to_le_bytes())
    }
    h.extend_from_slice(&f.scale.to_le_bytes());
    h.extend_from_slice(&f.revision.to_le_bytes());
    h.extend_from_slice(&(f.data.len() as u64).to_le_bytes());
    h.extend_from_slice(&hash(&f.data).to_le_bytes());
    h.extend_from_slice(&hash(&h).to_le_bytes());
    w.write_all(&h)
        .and_then(|_| w.write_all(&f.data))
        .map_err(|e| e.to_string())
}
pub(super) fn read_field(
    r: &mut impl Read,
    file_len: u64,
    uid: u64,
    expected: u64,
) -> Result<FogFieldSnapshot, String> {
    let mut h = [0; HEADER];
    if uid == 0 || expected == 0 || file_len < HEADER as u64 {
        return Err("missing or truncated fog field".into());
    }
    r.read_exact(&mut h).map_err(|e| e.to_string())?;
    let u16at = |i: usize| u16::from_le_bytes(h[i..i + 2].try_into().unwrap());
    let u32at = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
    let u64at = |i: usize| u64::from_le_bytes(h[i..i + 8].try_into().unwrap());
    if &h[..4] != b"GFOG"
        || u16at(4) != VERSION
        || u16at(6) != ALGORITHM
        || u64at(52) != hash(&h[..52])
    {
        return Err("invalid fog header, version or bake algorithm".into());
    }
    let format = match u32at(8) {
        1 => FogFieldFormat::R8Unorm,
        2 => FogFieldFormat::R16Float,
        _ => return Err("invalid fog field format".into()),
    };
    let size = [u32at(12), u32at(16), u32at(20)];
    let len = payload_len(size, format)?;
    let scale = f32::from_bits(u32at(24));
    let revision = u64at(28);
    if revision != expected
        || !scale.is_finite()
        || scale <= 0.0
        || u64at(36) != len as u64
        || file_len != (HEADER + len) as u64
    {
        return Err("stale fog field, invalid scale or payload size".into());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|e| e.to_string())?;
    bytes.resize(len, 0);
    r.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    if hash(&bytes) != u64at(44) {
        return Err("corrupt fog payload".into());
    }
    if matches!(format, FogFieldFormat::R16Float)
        && bytes.chunks_exact(2).any(|p| {
            let v = half::f16::from_le_bytes([p[0], p[1]]).to_f32();
            !v.is_finite() || v < 0.0 || !(v * scale).is_finite()
        })
    {
        return Err("invalid half-float fog samples".into());
    }
    Ok(FogFieldSnapshot {
        uid,
        revision,
        size,
        format,
        scale,
        data: bytes.into(),
    })
}
#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;
