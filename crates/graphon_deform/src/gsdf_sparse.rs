//! Narrow-band sparse .gsdf asset encoding (GSDB).
//! Near-surface RGBA16F texels remain bit-exact. Bricks entirely farther
//! than the requested band have a constant signed distance and no payload.
//! BakedSdfFile::load expands to dense only for legacy texture consumers.
use crate::asset_formats::BakedSdfFile;
use half::f16;

const EDGE: usize = 8;
const MAGIC: &[u8; 4] = b"GSDB";
const HEADER: usize = 48;

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        data[offset..offset + 4]
            .try_into()
            .expect("checked GSDB header"),
    )
}
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn encode(file: &BakedSdfFile, band: f32) -> Result<Vec<u8>, String> {
    file.validate()?;
    if !band.is_finite() || !(1.0e-5..=65504.0).contains(&band) {
        return Err("invalid sparse SDF narrow-band distance".into());
    }
    let n = file.resolution as usize;
    let grid = n / EDGE;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    push_u32(&mut bytes, file.version);
    push_u32(&mut bytes, file.resolution);
    push_u32(&mut bytes, file.signed as u32);
    for value in file.min.into_iter().chain(file.max) {
        push_u32(&mut bytes, value.to_bits());
    }
    push_u32(&mut bytes, band.to_bits());
    push_u32(&mut bytes, EDGE as u32);
    for bz in 0..grid {
        for by in 0..grid {
            for bx in 0..grid {
                let mut sign = 0i32;
                let mut uniform = true;
                'scan: for z in 0..EDGE {
                    for y in 0..EDGE {
                        for x in 0..EDGE {
                            let index =
                                ((((bz * EDGE + z) * n + (by * EDGE + y)) * n + bx * EDGE + x) * 4)
                                    + 3;
                            let d = f16::from_bits(file.texels[index]).to_f32();
                            let current = if d > band {
                                1
                            } else if d < -band {
                                -1
                            } else {
                                0
                            };
                            if current == 0 || (sign != 0 && sign != current) {
                                uniform = false;
                                break 'scan;
                            }
                            sign = current;
                        }
                    }
                }
                // Tile descriptors are one byte: 0 dense; 1 positive field;
                // 2 negative field. Out-of-band regions are constant clipped
                // distance, so any read of those tiles remains conservative.
                if uniform {
                    bytes.push(if sign > 0 { 1 } else { 2 });
                    continue;
                }
                bytes.push(0);
                for z in 0..EDGE {
                    for y in 0..EDGE {
                        for x in 0..EDGE {
                            let index =
                                (((bz * EDGE + z) * n + (by * EDGE + y)) * n + bx * EDGE + x) * 4;
                            for &word in &file.texels[index..index + 4] {
                                bytes.extend_from_slice(&word.to_le_bytes());
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(bytes)
}

pub fn decode(bytes: &[u8]) -> Result<BakedSdfFile, String> {
    if bytes.len() < HEADER || &bytes[..4] != MAGIC {
        return Err("invalid sparse GSDB header".into());
    }
    let version = word(bytes, 4);
    let resolution = word(bytes, 8);
    let signed = match word(bytes, 12) {
        0 => false,
        1 => true,
        _ => return Err("invalid sparse GSDB signed flag".into()),
    };
    let min = [16, 20, 24].map(|i| f32::from_bits(word(bytes, i)));
    let max = [28, 32, 36].map(|i| f32::from_bits(word(bytes, i)));
    let band = f32::from_bits(word(bytes, 40));
    let edge = word(bytes, 44);
    if ![32, 64, 128, 256].contains(&resolution)
        || edge != EDGE as u32
        || !band.is_finite()
        || !(1.0e-5..=65504.0).contains(&band)
    {
        return Err("invalid sparse GSDB resolution or band".into());
    }
    let n = resolution as usize;
    let grid = n / EDGE;
    let word_count = n
        .checked_mul(n)
        .and_then(|v| v.checked_mul(n))
        .and_then(|v| v.checked_mul(4))
        .ok_or("sparse GSDB size overflow")?;
    let mut texels = vec![0u16; word_count];
    let positive = f16::from_f32(band).to_bits();
    let negative = f16::from_f32(-band).to_bits();
    let mut offset = HEADER;
    for bz in 0..grid {
        for by in 0..grid {
            for bx in 0..grid {
                let marker = *bytes.get(offset).ok_or("truncated GSDB brick marker")?;
                offset += 1;
                if marker > 2 {
                    return Err("invalid GSDB brick marker".into());
                }
                let brick_bytes = if marker == 0 {
                    EDGE * EDGE * EDGE * 8
                } else {
                    0
                };
                let end = offset
                    .checked_add(brick_bytes)
                    .ok_or("GSDB size overflow")?;
                if end > bytes.len() {
                    return Err("truncated GSDB brick data".into());
                }
                for z in 0..EDGE {
                    for y in 0..EDGE {
                        for x in 0..EDGE {
                            let index =
                                (((bz * EDGE + z) * n + (by * EDGE + y)) * n + bx * EDGE + x) * 4;
                            if marker == 0 {
                                for lane in 0..4 {
                                    let start =
                                        offset + (z * EDGE * EDGE + y * EDGE + x) * 8 + lane * 2;
                                    texels[index + lane] =
                                        u16::from_le_bytes([bytes[start], bytes[start + 1]]);
                                }
                            } else {
                                texels[index + 3] = if marker == 1 { positive } else { negative };
                            }
                        }
                    }
                }
                offset = end;
            }
        }
    }
    if offset != bytes.len() {
        return Err("oversized GSDB payload".into());
    }
    let result = BakedSdfFile {
        version,
        resolution,
        min,
        max,
        signed,
        texels,
    };
    result.validate()?;
    Ok(result)
}
