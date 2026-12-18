//! Single-channel lossless export and import for PNG and KTX2.
use super::{BitDepth, Parameters, Texture};
use std::io::Cursor;
use std::path::Path;

pub fn encode_png_frame(texture: &Texture, frame: usize) -> Result<Vec<u8>, String> {
    let side = texture.width();
    if frame >= texture.layers() {
        return Err("Invalid noise frame".into());
    }
    let mut result = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut result, side as u32, side as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(match texture.parameters.bit_depth {
            BitDepth::R8 => png::BitDepth::Eight,
            BitDepth::R16 => png::BitDepth::Sixteen,
        });
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        let source = &texture.pixels[frame * side * side..(frame + 1) * side * side];
        let bytes: Vec<u8> = match texture.parameters.bit_depth {
            BitDepth::R8 => source
                .iter()
                .map(|&v| ((v as u32 * 255 + 32767) / 65535) as u8)
                .collect(),
            BitDepth::R16 => source.iter().flat_map(|v| v.to_be_bytes()).collect(),
        };
        writer.write_image_data(&bytes).map_err(|e| e.to_string())?;
    }
    Ok(result)
}

pub fn decode_png(bytes: &[u8]) -> Result<Texture, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader.output_buffer_size().ok_or("PNG output too large")?;
    let mut raw = vec![0u8; size];
    let frame = reader.next_frame(&mut raw).map_err(|e| e.to_string())?;
    if frame.width != frame.height
        || ![16, 32, 64, 128, 256, 512].contains(&frame.width)
        || frame.color_type != png::ColorType::Grayscale
    {
        return Err("PNG must be a supported square grayscale mask".into());
    }
    let depth = match frame.bit_depth {
        png::BitDepth::Eight => BitDepth::R8,
        png::BitDepth::Sixteen => BitDepth::R16,
        _ => return Err("PNG must be 8-bit or 16-bit grayscale".into()),
    };
    let samples = match depth {
        BitDepth::R8 => raw[..frame.buffer_size()]
            .iter()
            .map(|v| *v as u16 * 257)
            .collect(),
        BitDepth::R16 => raw[..frame.buffer_size()]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect(),
    };
    let parameters = Parameters {
        size: frame.width,
        bit_depth: depth,
        ..Parameters::default()
    };
    Ok(Texture {
        parameters,
        pixels: samples,
    })
}

const KTX2_MAGIC: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];
const VK_FORMAT_R8_UNORM: u32 = 9;
const VK_FORMAT_R16_UNORM: u32 = 70;
fn push32(target: &mut Vec<u8>, n: u32) {
    target.extend_from_slice(&n.to_le_bytes());
}
fn push64(target: &mut Vec<u8>, n: u64) {
    target.extend_from_slice(&n.to_le_bytes());
}
fn get32(bytes: &[u8], start: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(
        bytes
            .get(start..start + 4)
            .ok_or("Truncated KTX2 header")?
            .try_into()
            .map_err(|_| "Invalid KTX2 field")?,
    ))
}
fn get64(bytes: &[u8], start: usize) -> Result<u64, String> {
    Ok(u64::from_le_bytes(
        bytes
            .get(start..start + 8)
            .ok_or("Truncated KTX2 header")?
            .try_into()
            .map_err(|_| "Invalid KTX2 field")?,
    ))
}
fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// Vulkan-defined single-component, linear, uncompressed 2D image or 2D array.
/// DFD: 4-byte total size, 24-byte basic descriptor, 16-byte R sample.
pub fn encode_ktx2(texture: &Texture) -> Result<Vec<u8>, String> {
    texture.parameters.validate()?;
    let layers = texture.layers();
    encode_scalar_ktx2(
        texture.parameters.size,
        texture.parameters.size,
        if layers == 1 { 0 } else { layers as u32 },
        texture.parameters.bit_depth.bytes(),
        &texture.quantized(),
    )
}

/// Linear R8/R16 UNORM; layer_count==0 means ordinary D2 even for a single image.
pub(crate) fn encode_scalar_ktx2(
    width: u32,
    height: u32,
    layer_count: u32,
    bpp: usize,
    image: &[u8],
) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(layer_count.max(1) as usize))
        .and_then(|n| n.checked_mul(bpp));
    if width == 0 || height == 0 || !matches!(bpp, 1 | 2) || expected != Some(image.len()) {
        return Err("Invalid scalar texture extent or data size".into());
    }
    const DFD_SIZE: usize = 44;
    const HEADER_SIZE: usize = 80;
    const LEVEL_INDEX_SIZE: usize = 24;
    let dfd_offset = HEADER_SIZE + LEVEL_INDEX_SIZE;
    let kvd_offset = dfd_offset + DFD_SIZE;
    let writer = b"KTXwriter\0GraphonEngine Blue Noise\0";
    let kvd_length = 4 + align4(writer.len());
    let data_offset = kvd_offset + kvd_length;
    let mut result = Vec::with_capacity(data_offset + image.len());
    result.extend_from_slice(&KTX2_MAGIC);
    push32(
        &mut result,
        if bpp == 1 {
            VK_FORMAT_R8_UNORM
        } else {
            VK_FORMAT_R16_UNORM
        },
    );
    push32(&mut result, bpp as u32); // typeSize
    push32(&mut result, width);
    push32(&mut result, height);
    push32(&mut result, 0); // pixelDepth (2D)
    push32(&mut result, layer_count);
    push32(&mut result, 1); // faceCount
    push32(&mut result, 1); // levelCount
    push32(&mut result, 0); // no supercompression
    push32(&mut result, dfd_offset as u32);
    push32(&mut result, DFD_SIZE as u32);
    push32(&mut result, kvd_offset as u32); // kvdOffset
    push32(&mut result, kvd_length as u32); // kvdLength
    push64(&mut result, 0); // sgdOffset
    push64(&mut result, 0); // sgdLength
    assert_eq!(result.len(), HEADER_SIZE);
    push64(&mut result, data_offset as u64);
    push64(&mut result, image.len() as u64);
    push64(&mut result, image.len() as u64);
    assert_eq!(result.len(), dfd_offset);
    // Khronos Data Format Descriptor (KHR_DF_MODEL_RGBSDA, linear transfer).
    push32(&mut result, DFD_SIZE as u32);
    result.extend_from_slice(&0u16.to_le_bytes()); // KHR_DF_VENDORID_KHRONOS
    result.extend_from_slice(&0u16.to_le_bytes()); // KHR_DF_KHR_DESCRIPTORTYPE_BASICFORMAT
    result.extend_from_slice(&2u16.to_le_bytes()); // KHR_DF_VERSIONNUMBER_LATEST
    result.extend_from_slice(&40u16.to_le_bytes()); // descriptorBlockSize
    result.extend_from_slice(&[1, 1, 1, 0]); // model RGBSDA, primaries BT709, transfer linear, flags
    result.extend_from_slice(&[0, 0, 0, 0]); // texel block dimensions minus 1
    result.extend_from_slice(&[bpp as u8, 0, 0, 0, 0, 0, 0, 0]); // bytes per plane
    result.extend_from_slice(&0u16.to_le_bytes()); // sample bit offset
    result.push((bpp * 8 - 1) as u8); // bitLength
    result.push(0); // red channel
    result.extend_from_slice(&[0, 0, 0, 0]); // sample positions
    push32(&mut result, 0);
    push32(&mut result, if bpp == 1 { 255 } else { 65535 });
    assert_eq!(result.len(), dfd_offset + DFD_SIZE);
    push32(&mut result, writer.len() as u32);
    result.extend_from_slice(writer);
    result.resize(data_offset, 0);
    result.extend_from_slice(image);
    Ok(result)
}

pub fn decode_ktx2(bytes: &[u8]) -> Result<Texture, String> {
    if bytes.get(..12) != Some(KTX2_MAGIC.as_slice()) {
        return Err("Invalid KTX2 identifier".into());
    }
    let bit_depth = match get32(bytes, 12)? {
        VK_FORMAT_R8_UNORM => BitDepth::R8,
        VK_FORMAT_R16_UNORM => BitDepth::R16,
        _ => return Err("KTX2 requires VK_FORMAT_R8_UNORM or VK_FORMAT_R16_UNORM".into()),
    };
    let bpp = bit_depth.bytes();
    if get32(bytes, 16)? != bpp as u32
        || get32(bytes, 28)? != 0
        || get32(bytes, 36)? != 1
        || get32(bytes, 40)? != 1
        || get32(bytes, 44)? != 0
    {
        return Err("KTX2 is not a single-level uncompressed 2D image/array".into());
    }
    let side = get32(bytes, 20)?;
    if side != get32(bytes, 24)? || ![16, 32, 64, 128, 256, 512].contains(&side) {
        return Err("Unsupported KTX2 texture size".into());
    }
    let frames = get32(bytes, 32)?.max(1);
    if frames > 1 && ![8, 16, 32, 64].contains(&frames) {
        return Err("Unsupported KTX2 texture array depth".into());
    }
    let dfd_offset = get32(bytes, 48)? as usize;
    let dfd_length = get32(bytes, 52)? as usize;
    let dfd = bytes
        .get(dfd_offset..dfd_offset.checked_add(dfd_length).ok_or("Overflow")?)
        .ok_or("KTX2 DFD is missing")?;
    if dfd.len() < 44
        || get32(dfd, 0)? != dfd_length as u32
        || dfd[12] != 1
        || dfd[14] != 1
        || dfd[20] != bpp as u8
        || dfd[30] != (8 * bpp - 1) as u8
    {
        return Err("KTX2 DFD must describe linear single-channel unsigned normalized data".into());
    }
    let offset = get64(bytes, 80)? as usize;
    let size = get64(bytes, 88)? as usize;
    let expected = (side as usize) * (side as usize) * (frames as usize) * bpp;
    if size != expected || get64(bytes, 96)? as usize != expected {
        return Err("KTX2 level size mismatch".into());
    }
    let data = bytes
        .get(offset..offset.checked_add(size).ok_or("Overflow")?)
        .ok_or("Truncated KTX2 image")?;
    let pixels = if bpp == 1 {
        data.iter().map(|v| *v as u16 * 257).collect()
    } else {
        data.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect()
    };
    let parameters = Parameters {
        size: side,
        layers: frames,
        bit_depth,
        algorithm: if frames > 1 {
            super::Algorithm::Spatiotemporal
        } else {
            super::Algorithm::Classic
        },
        ..Parameters::default()
    };
    Ok(Texture { parameters, pixels })
}

pub fn export(texture: &Texture, path: &Path) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = match ext.as_str() {
        "png" if texture.layers() == 1 => encode_png_frame(texture, 0)?,
        "png" => {
            return Err(
                "PNG stores one frame; select a frame explicitly or use KTX2 for a full array"
                    .into(),
            )
        }
        "ktx2" => encode_ktx2(texture)?,
        _ => return Err("Use .png or .ktx2".into()),
    };
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}
pub fn import(path: &Path) -> Result<Texture, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    match path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => decode_png(&bytes),
        "ktx2" => decode_ktx2(&bytes),
        _ => Err("Use .png or .ktx2".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::blue_noise::{generate, Algorithm};
    #[test]
    fn png_ktx2_roundtrip_r8_r16_and_arrays() {
        for depth in [BitDepth::R8, BitDepth::R16] {
            for frames in [1, 8] {
                let p = Parameters {
                    algorithm: if frames == 1 {
                        Algorithm::Classic
                    } else {
                        Algorithm::Spatiotemporal
                    },
                    size: 16,
                    layers: frames.max(8),
                    bit_depth: depth,
                    ..Parameters::default()
                };
                let image = generate(&p, |_| {}, || false).unwrap();
                let ktx = decode_ktx2(&encode_ktx2(&image).unwrap()).unwrap();
                assert_eq!(ktx.quantized(), image.quantized());
                assert_eq!(ktx.layers(), image.layers());
                let again = decode_ktx2(&encode_ktx2(&ktx).unwrap()).unwrap();
                assert_eq!(again.quantized(), image.quantized());
                assert_eq!(ktx.parameters.size, p.size);
                assert_eq!(ktx.parameters.bit_depth, p.bit_depth);
                let png = decode_png(&encode_png_frame(&image, 0).unwrap()).unwrap();
                let plane = 16 * 16 * depth.bytes();
                assert_eq!(png.quantized(), image.quantized()[..plane]);
            }
        }
    }
}
